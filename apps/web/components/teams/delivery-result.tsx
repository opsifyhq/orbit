import { Badge } from "@/components/ui/badge";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import {
  deliveryLabel,
  deliveryView,
  nextStep,
  ranButNotDelivered,
  requirementLabel,
  requirementState,
  resultCodeHost,
  type DeliveryResult,
} from "@/lib/delivery-result";
import { cn } from "@/lib/utils";

/** The delivery result as a badge. Renders nothing for runs without a completion policy. */
export function DeliveryBadge({
  result,
  codeHost,
  className,
}: {
  result?: string | null;
  /** `github` or `gitlab`. Without it the words are GitHub's, as version 1 results are. */
  codeHost?: string | null;
  className?: string;
}) {
  const view = deliveryView(result);
  if (!view) return null;
  return (
    <Badge variant={view.tone} className={className}>
      {deliveryLabel(result, codeHost)}
    </Badge>
  );
}

/** Result, reason, next step and each requirement with the evidence that decided it. */
export function DeliveryPanel({ delivery }: { delivery: DeliveryResult }) {
  const codeHost = resultCodeHost(delivery);
  const next = nextStep(delivery.nextAction, delivery.retry, codeHost, delivery.result);
  // The page already states the reason in a callout for this case.
  const notDelivered = ranButNotDelivered(delivery.executionStatus, delivery.result);
  return (
    <Card>
      <CardHeader className="gap-2">
        <div className="flex flex-wrap items-center gap-2">
          <CardTitle as="h2">Delivery</CardTitle>
          <DeliveryBadge result={delivery.result} codeHost={codeHost} />
        </div>
        {notDelivered ? null : (
          <p className="break-words text-sm text-muted-foreground">{delivery.reason}</p>
        )}
        {next ? <p className="break-words text-sm">{next}</p> : null}
      </CardHeader>
      {delivery.requirements.length ? (
        <CardContent className="p-0 sm:p-0">
          <ul className="divide-y border-t">
            {delivery.requirements.map((requirement, index) => {
              const state = requirementState(requirement.state);
              return (
                <li
                  key={`${requirement.id}-${index}`}
                  className="flex flex-col gap-1 px-4 py-2.5 sm:flex-row sm:items-baseline sm:gap-3 sm:px-5"
                >
                  <span className="text-sm font-medium sm:w-48 sm:shrink-0">
                    {requirementLabel(requirement.id, codeHost)}
                  </span>
                  <span
                    className={cn(
                      "min-w-0 flex-1 break-words text-[13px] text-muted-foreground",
                      !requirement.detail && "hidden sm:block",
                    )}
                  >
                    {requirement.detail}
                  </span>
                  <Badge variant={state.tone} className="self-start sm:self-auto">
                    {state.label}
                  </Badge>
                </li>
              );
            })}
          </ul>
        </CardContent>
      ) : null}
    </Card>
  );
}
