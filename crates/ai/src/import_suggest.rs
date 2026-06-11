//! One-shot AI suggestion for CSV import column mappings (NON-streaming).
//!
//! Reuses the deterministic detection in [`crate::tools::import_csv`] and, when a
//! BYOK provider is configured, enriches the ambiguous bits with a SINGLE LLM
//! call (the same per-provider pattern as the title generator). Always returns a
//! reviewable proposal — it never validates or imports; the wizard drives
//! parse → check → import after the user reviews/edits.

use std::collections::HashMap;
use std::sync::Arc;

use reqwest::Client as HttpClient;
use rig::{
    client::{CompletionClient, Nothing},
    completion::Prompt,
    providers::{anthropic, gemini, groq, ollama, openai, openrouter},
};
use serde::Deserialize;
use serde_json::{Map, Value};

use wealthfolio_core::activities::{import_type, ImportMappingData, ParseConfig};

use crate::env::AiEnvironment;
use crate::error::AiError;
use crate::providers::ProviderService;
use crate::tools::import_csv::{
    auto_detect_field_mapping_values, estimate_confidence, is_transaction_account_type,
    merge_activity_mappings, sanitize_mapping_accounts, sanitize_mapping_for_account,
    ImportCsvMappingOutput,
};

/// Canonical activity types the LLM is allowed to propose. Anything else is dropped.
const VALID_ACTIVITY_TYPES: &[&str] = &[
    "BUY",
    "SELL",
    "DIVIDEND",
    "INTEREST",
    "DEPOSIT",
    "WITHDRAWAL",
    "TRANSFER_IN",
    "TRANSFER_OUT",
    "FEE",
    "TAX",
    "SPLIT",
    "CREDIT",
    "ADJUSTMENT",
];

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SuggestImportMappingRequest {
    pub csv_content: String,
    #[serde(default)]
    pub account_id: Option<String>,
    #[serde(default)]
    pub provider_id: Option<String>,
    #[serde(default)]
    pub model_id: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LlmSuggestion {
    #[serde(default)]
    symbol_mappings: HashMap<String, String>,
    #[serde(default)]
    activity_mappings: HashMap<String, Vec<String>>,
    #[serde(default)]
    activity_type_inference: Option<Value>,
}

/// Produce a proposed import mapping for the given CSV. Deterministic baseline
/// (always) + optional one-shot LLM enrichment (when a key is configured).
pub async fn suggest_import_mapping<E: AiEnvironment + 'static>(
    env: Arc<E>,
    req: SuggestImportMappingRequest,
) -> Result<ImportCsvMappingOutput, AiError> {
    let accounts = env.account_service().get_active_non_archived_accounts()?;

    // Resolve the target account + its type (fall back to the first account).
    let account = req
        .account_id
        .as_ref()
        .and_then(|id| accounts.iter().find(|a| &a.id == id))
        .or_else(|| accounts.first());
    let account_id = account.map(|a| a.id.clone());
    let account_type = account.map(|a| a.account_type.clone());
    let is_txn = is_transaction_account_type(account_type.as_deref());

    // Structural parse (delimiter/encoding handled in core).
    let parse_config = ParseConfig {
        default_currency: Some(env.base_currency()),
        ..Default::default()
    };
    let parsed = env
        .activity_service()
        .parse_csv(req.csv_content.as_bytes(), &parse_config)?;
    let headers = parsed.headers.clone();

    // Deterministic baseline mapping.
    let field_mappings = auto_detect_field_mapping_values(&headers, is_txn);

    // One best-effort LLM call to enrich ambiguous bits; never fatal.
    let provider_service = ProviderService::new(env.clone());
    let settings = provider_service.get_settings().ok();
    let provider_id = req
        .provider_id
        .filter(|s| !s.trim().is_empty())
        .or_else(|| settings.as_ref().map(|s| s.provider_id.clone()))
        .unwrap_or_default();
    let model_id = req
        .model_id
        .filter(|s| !s.trim().is_empty())
        .or_else(|| settings.as_ref().map(|s| s.model.clone()))
        .unwrap_or_default();
    let can_call = !provider_id.is_empty()
        && !model_id.is_empty()
        && (provider_id == "ollama" || provider_service.has_api_key(&provider_id));

    let llm = if can_call {
        match call_llm(&provider_service, &provider_id, &model_id, &headers, &parsed.rows).await {
            Ok(s) => s,
            Err(e) => {
                log::warn!("import-mapping LLM suggestion failed; using deterministic only: {e}");
                LlmSuggestion::default()
            }
        }
    } else {
        LlmSuggestion::default()
    };

    let activity_type_inference = llm.activity_type_inference.and_then(validate_inference);

    let mut mapping = ImportMappingData {
        account_id: account_id.clone().unwrap_or_default(),
        context_kind: import_type::ACTIVITY.to_string(),
        field_mappings,
        activity_mappings: merge_activity_mappings(
            Some(llm.activity_mappings),
            account_type.as_deref(),
        ),
        symbol_mappings: if is_txn {
            HashMap::new()
        } else {
            llm.symbol_mappings
        },
        parse_config: Some(parse_config.clone()),
        activity_type_inference,
        ..Default::default()
    };
    mapping = sanitize_mapping_accounts(mapping, &accounts);
    mapping = sanitize_mapping_for_account(mapping, account_type.as_deref());

    let mapping_confidence = estimate_confidence(&mapping, is_txn);

    Ok(ImportCsvMappingOutput {
        applied_mapping: mapping,
        parse_config,
        account_id,
        detected_headers: headers,
        // The wizard already holds the parsed rows; don't echo them back.
        sample_rows: Vec::new(),
        total_rows: parsed.rows.len(),
        mapping_confidence,
        available_accounts: Vec::new(),
        used_saved_profile: false,
    })
}

/// Single non-streaming completion, per-provider (mirrors title_generator).
async fn call_llm<E: AiEnvironment + 'static>(
    provider_service: &ProviderService<E>,
    provider_id: &str,
    model_id: &str,
    headers: &[String],
    rows: &[Vec<String>],
) -> Result<LlmSuggestion, AiError> {
    let api_key = provider_service.get_api_key(provider_id)?;
    let provider_url = provider_service.get_provider_url(provider_id);

    let sample: Vec<&Vec<String>> = rows.iter().take(5).collect();
    let prompt = format!(
        "You map messy bank/broker CSV exports for a personal-finance app.\n\
Headers: {headers:?}\n\
Sample rows: {sample:?}\n\n\
Return ONLY minified JSON (no prose, no markdown fences) with this shape:\n\
{{\"symbolMappings\":{{\"<company name>\":\"<TICKER>\"}},\
\"activityMappings\":{{\"<CANONICAL_TYPE>\":[\"<csv label>\"]}},\
\"activityTypeInference\":{{\"fromSign\":{{\"positive\":\"<TYPE>\",\"negative\":\"<TYPE>\"}},\
\"fromDescription\":[{{\"contains\":\"<keyword>\",\"activityType\":\"<TYPE>\"}}]}}}}\n\
Rules: every TYPE/CANONICAL_TYPE MUST be one of {VALID_ACTIVITY_TYPES:?}. \
Use activityTypeInference ONLY when there is no explicit type column (infer from the \
amount sign and/or description keywords). Omit any key you are unsure about. \
For cash/credit-card statements do NOT propose symbolMappings."
    );

    let response: String = match provider_id {
        "anthropic" => {
            let key = api_key.ok_or_else(|| AiError::MissingApiKey(provider_id.to_string()))?;
            let mut builder = anthropic::Client::<HttpClient>::builder().api_key(&key);
            if let Some(url) = provider_url {
                builder = builder.base_url(&url);
            }
            let client = builder.build().map_err(|e| AiError::Provider(e.to_string()))?;
            client
                .agent(model_id)
                .max_tokens(1024)
                .build()
                .prompt(&prompt)
                .await
                .map_err(|e| AiError::Provider(e.to_string()))?
        }
        "gemini" | "google" => {
            let key = api_key.ok_or_else(|| AiError::MissingApiKey(provider_id.to_string()))?;
            let mut builder = gemini::Client::<HttpClient>::builder().api_key(&key);
            if let Some(url) = provider_url {
                builder = builder.base_url(&url);
            }
            let client = builder.build().map_err(|e| AiError::Provider(e.to_string()))?;
            client
                .agent(model_id)
                .build()
                .prompt(&prompt)
                .await
                .map_err(|e| AiError::Provider(e.to_string()))?
        }
        "groq" => {
            let key = api_key.ok_or_else(|| AiError::MissingApiKey(provider_id.to_string()))?;
            let mut builder = groq::Client::<HttpClient>::builder().api_key(&key);
            if let Some(url) = provider_url {
                builder = builder.base_url(&url);
            }
            let client = builder.build().map_err(|e| AiError::Provider(e.to_string()))?;
            client
                .agent(model_id)
                .build()
                .prompt(&prompt)
                .await
                .map_err(|e| AiError::Provider(e.to_string()))?
        }
        "ollama" => {
            let mut builder = ollama::Client::<HttpClient>::builder().api_key(Nothing);
            if let Some(url) = provider_url {
                builder = builder.base_url(&url);
            }
            let client = builder.build().map_err(|e| AiError::Provider(e.to_string()))?;
            client
                .agent(model_id)
                .build()
                .prompt(&prompt)
                .await
                .map_err(|e| AiError::Provider(e.to_string()))?
        }
        "openrouter" => {
            let key = api_key.ok_or_else(|| AiError::MissingApiKey(provider_id.to_string()))?;
            let mut builder = openrouter::Client::<HttpClient>::builder().api_key(&key);
            if let Some(url) = provider_url {
                builder = builder.base_url(&url);
            }
            let client = builder.build().map_err(|e| AiError::Provider(e.to_string()))?;
            client
                .agent(model_id)
                .build()
                .prompt(&prompt)
                .await
                .map_err(|e| AiError::Provider(e.to_string()))?
        }
        _ => {
            let key = api_key.ok_or_else(|| AiError::MissingApiKey(provider_id.to_string()))?;
            let mut builder = openai::Client::<HttpClient>::builder().api_key(&key);
            if let Some(url) = provider_url {
                builder = builder.base_url(&url);
            }
            let client = builder.build().map_err(|e| AiError::Provider(e.to_string()))?;
            client
                .agent(model_id)
                .build()
                .prompt(&prompt)
                .await
                .map_err(|e| AiError::Provider(e.to_string()))?
        }
    };

    let json = extract_json_object(&response)
        .ok_or_else(|| AiError::Provider("no JSON object in LLM response".to_string()))?;
    serde_json::from_str(&json).map_err(|e| AiError::Provider(format!("bad suggestion JSON: {e}")))
}

/// Pull the first {...} object out of a possibly-fenced LLM response.
fn extract_json_object(s: &str) -> Option<String> {
    let trimmed = s.trim();
    let start = trimmed.find('{')?;
    let end = trimmed.rfind('}')?;
    if end > start {
        Some(trimmed[start..=end].to_string())
    } else {
        None
    }
}

fn is_valid_type(t: &str) -> bool {
    VALID_ACTIVITY_TYPES.contains(&t)
}

/// Keep only inference rules referencing known activity types; drop the rest.
fn validate_inference(v: Value) -> Option<Value> {
    let obj = v.as_object()?;
    let mut out = Map::new();

    if let Some(sign) = obj.get("fromSign").and_then(Value::as_object) {
        let mut clean = Map::new();
        for key in ["positive", "negative", "zero"] {
            if let Some(t) = sign.get(key).and_then(Value::as_str) {
                if is_valid_type(t) {
                    clean.insert(key.to_string(), Value::String(t.to_string()));
                }
            }
        }
        if !clean.is_empty() {
            out.insert("fromSign".to_string(), Value::Object(clean));
        }
    }

    if let Some(arr) = obj.get("fromDescription").and_then(Value::as_array) {
        let rules: Vec<Value> = arr
            .iter()
            .filter_map(|rule| {
                let ro = rule.as_object()?;
                let contains = ro
                    .get("contains")
                    .or_else(|| ro.get("keyword"))
                    .and_then(Value::as_str)?
                    .trim();
                let activity_type = ro.get("activityType").and_then(Value::as_str)?;
                if contains.is_empty() || !is_valid_type(activity_type) {
                    return None;
                }
                let mut m = Map::new();
                m.insert("contains".to_string(), Value::String(contains.to_string()));
                m.insert(
                    "activityType".to_string(),
                    Value::String(activity_type.to_string()),
                );
                if let Some(subtype) = ro.get("subtype").and_then(Value::as_str) {
                    m.insert("subtype".to_string(), Value::String(subtype.to_string()));
                }
                Some(Value::Object(m))
            })
            .collect();
        if !rules.is_empty() {
            out.insert("fromDescription".to_string(), Value::Array(rules));
        }
    }

    if out.is_empty() {
        None
    } else {
        Some(Value::Object(out))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_json_strips_fences_and_prose() {
        let r = "Sure! ```json\n{\"a\":1}\n``` done";
        assert_eq!(extract_json_object(r).as_deref(), Some("{\"a\":1}"));
    }

    #[test]
    fn validate_inference_drops_unknown_types_and_empties() {
        let v = serde_json::json!({
            "fromSign": { "positive": "DEPOSIT", "negative": "NONSENSE" },
            "fromDescription": [
                { "contains": "STARBUCKS", "activityType": "WITHDRAWAL" },
                { "contains": "x", "activityType": "BOGUS" },
                { "contains": "", "activityType": "DEPOSIT" }
            ]
        });
        let out = validate_inference(v).expect("some rules survive");
        assert_eq!(out["fromSign"]["positive"], "DEPOSIT");
        assert!(out["fromSign"].get("negative").is_none());
        let desc = out["fromDescription"].as_array().unwrap();
        assert_eq!(desc.len(), 1);
        assert_eq!(desc[0]["activityType"], "WITHDRAWAL");
    }

    #[test]
    fn validate_inference_none_when_all_invalid() {
        let v = serde_json::json!({ "fromSign": { "positive": "NOPE" } });
        assert!(validate_inference(v).is_none());
    }
}
