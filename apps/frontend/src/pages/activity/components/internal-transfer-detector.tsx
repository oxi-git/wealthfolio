import { useCallback, useState } from "react";
import {
  Button,
  Card,
  CardContent,
  CardHeader,
  CardTitle,
  Icons,
} from "@wealthfolio/ui";
import { useAccounts } from "@/hooks/use-accounts";
import type { AutoDetectResult, DetectedTransferCandidate } from "@/lib/types";
import { formatAmount, formatDateTime } from "@/lib/utils";
import { useActivityMutations } from "../hooks/use-activity-mutations";

const pairKey = (c: DetectedTransferCandidate) => `${c.transferOutId}:${c.transferInId}`;

/**
 * "Detect internal transfers" action + review list. Runs auto-detection (which
 * auto-links high-confidence pairs server-side), then lets the user confirm or
 * dismiss the looser NeedsReview candidates. Confirm reuses the existing
 * link-transfer flow; dismiss just hides the row locally.
 */
export function InternalTransferDetector() {
  const { accounts } = useAccounts({ filterActive: false, includeArchived: true });
  const { detectInternalTransfersMutation, linkTransferActivitiesMutation } =
    useActivityMutations();

  const [result, setResult] = useState<AutoDetectResult | null>(null);
  const [confirmingKey, setConfirmingKey] = useState<string | null>(null);

  const accountName = useCallback(
    (id: string) => accounts.find((a) => a.id === id)?.name ?? id,
    [accounts],
  );

  const removeCandidate = useCallback((candidate: DetectedTransferCandidate) => {
    setResult((prev) =>
      prev
        ? {
            ...prev,
            needsReview: prev.needsReview.filter((c) => pairKey(c) !== pairKey(candidate)),
          }
        : prev,
    );
  }, []);

  const handleDetect = useCallback(async () => {
    const detection = await detectInternalTransfersMutation.mutateAsync(undefined);
    setResult(detection);
  }, [detectInternalTransfersMutation]);

  const handleConfirm = useCallback(
    async (candidate: DetectedTransferCandidate) => {
      setConfirmingKey(pairKey(candidate));
      try {
        await linkTransferActivitiesMutation.mutateAsync({
          activityAId: candidate.transferInId,
          activityBId: candidate.transferOutId,
        });
        removeCandidate(candidate);
      } finally {
        setConfirmingKey(null);
      }
    },
    [linkTransferActivitiesMutation, removeCandidate],
  );

  const candidates = result?.needsReview ?? [];
  const autoLinked = result?.autoLinked ?? 0;
  const showPanel = result !== null && (autoLinked > 0 || candidates.length > 0);

  return (
    <div className="flex flex-col gap-3">
      <div>
        <Button
          variant="outline"
          size="sm"
          onClick={handleDetect}
          disabled={detectInternalTransfersMutation.isPending}
        >
          {detectInternalTransfersMutation.isPending ? (
            <Icons.Spinner className="mr-2 h-4 w-4 animate-spin" />
          ) : (
            <Icons.Link className="mr-2 h-4 w-4" />
          )}
          Detect transfers
        </Button>
      </div>

      {showPanel ? (
        <Card>
          <CardHeader className="flex flex-row items-center justify-between space-y-0 pb-2">
            <CardTitle className="text-sm font-medium">Internal transfer detection</CardTitle>
            <Button
              variant="ghost"
              size="sm"
              onClick={() => setResult(null)}
              aria-label="Close detection results"
            >
              <Icons.X className="h-4 w-4" />
            </Button>
          </CardHeader>
          <CardContent className="space-y-3">
            {autoLinked > 0 ? (
              <div className="text-success flex items-center gap-2 text-sm">
                <Icons.CheckCircle className="h-4 w-4" />
                <span>
                  Auto-linked {autoLinked} high-confidence transfer{autoLinked === 1 ? "" : "s"}.
                </span>
              </div>
            ) : null}

            {candidates.length > 0 ? (
              <div className="space-y-2">
                <p className="text-muted-foreground text-xs">
                  {candidates.length} pair{candidates.length === 1 ? "" : "s"} need review:
                </p>
                {candidates.map((candidate) => {
                  const key = pairKey(candidate);
                  const isProcessing = confirmingKey === key;
                  return (
                    <div
                      key={key}
                      className="bg-muted/30 flex items-center justify-between gap-3 rounded-md border px-3 py-2 text-sm"
                    >
                      <div className="flex min-w-0 flex-1 flex-col gap-0.5">
                        <span className="truncate font-medium">
                          {accountName(candidate.fromAccountId)} →{" "}
                          {accountName(candidate.toAccountId)}
                        </span>
                        <span className="text-muted-foreground text-xs">
                          {formatDateTime(candidate.outDate).date} ·{" "}
                          {formatAmount(candidate.outAmount, candidate.currency)}
                        </span>
                      </div>
                      <div className="flex shrink-0 items-center gap-1">
                        <Button size="sm" onClick={() => handleConfirm(candidate)} disabled={isProcessing}>
                          {isProcessing ? (
                            <Icons.Spinner className="mr-1 h-3.5 w-3.5 animate-spin" />
                          ) : (
                            <Icons.Link className="mr-1 h-3.5 w-3.5" />
                          )}
                          Confirm
                        </Button>
                        <Button
                          size="sm"
                          variant="outline"
                          onClick={() => removeCandidate(candidate)}
                          disabled={isProcessing}
                        >
                          Dismiss
                        </Button>
                      </div>
                    </div>
                  );
                })}
              </div>
            ) : null}
          </CardContent>
        </Card>
      ) : null}
    </div>
  );
}
