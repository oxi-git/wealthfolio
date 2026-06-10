// Tauri-specific activity commands
import type { ParseConfig, ParsedCsvResult } from "@/lib/types";
import { invoke, logger } from "./core";

/**
 * Parse a CSV file with the given configuration.
 * Tauri implementation: reads file as ArrayBuffer and invokes parse_csv command.
 */
export const parseCsv = async (file: File, config: ParseConfig): Promise<ParsedCsvResult> => {
  try {
    const buffer = await file.arrayBuffer();
    const content = Array.from(new Uint8Array(buffer));
    return await invoke<ParsedCsvResult>("parse_csv", { content, config });
  } catch (err) {
    logger.error("Error parsing CSV file:", err);
    throw err;
  }
};

/**
 * Parse a spreadsheet file (XLS/XLSX/XLSB/ODS) with the given configuration.
 * Tauri implementation: reads file as ArrayBuffer and invokes parse_xlsx command.
 */
export const parseXlsx = async (file: File, config: ParseConfig): Promise<ParsedCsvResult> => {
  try {
    const buffer = await file.arrayBuffer();
    const content = Array.from(new Uint8Array(buffer));
    return await invoke<ParsedCsvResult>("parse_xlsx", { content, config });
  } catch (err) {
    logger.error("Error parsing spreadsheet file:", err);
    throw err;
  }
};
