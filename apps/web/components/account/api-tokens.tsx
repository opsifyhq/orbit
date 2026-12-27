"use client";

import { useState } from "react";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { Check, Copy, KeyRound, Plus } from "lucide-react";
import { toast } from "sonner";

import { LearnMore, ListSkeleton } from "@/components/settings/shared";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Callout } from "@/components/ui/callout";
import { Card } from "@/components/ui/card";
import { useConfirm } from "@/components/ui/confirm";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { LoadError, StaleNotice } from "@/components/ui/load-error";
import { EmptyState } from "@/components/ui/empty-state";
import { Field } from "@/components/ui/field";
import { Input } from "@/components/ui/input";
import { Section } from "@/components/ui/section";
import { api } from "@/lib/api";
import { copyText } from "@/lib/browser";
import { queryKeys, unwrap, useApiTokens, useMe } from "@/lib/queries";
import { formatDate, formatDateTime, relativeTime } from "@/lib/utils";
import { errorMessage } from "@orbit/api-client";

/**
 * API tokens. The API decides whose tokens are listed (your own; owners and admins see
 * everyone's). Listing needs `settings:read`, creating and revoking `settings:write`.
 */
export function ApiTokens({ canManage }: { canManage: boolean }) {
  const tokens = useApiTokens();
  const me = useMe();
  const queryClient = useQueryClient();
  const confirm = useConfirm();
  const [dialogOpen, setDialogOpen] = useState(false);
  const [tokenName, setTokenName] = useState("");
  const [nameError, setNameError] = useState<string | null>(null);
  // The value is shown once and cannot be fetched again, so it must survive anything
  // that does not concern this very token.
  const [createdToken, setCreatedToken] = useState<{ id: string; value: string } | null>(null);
  const [copied, setCopied] = useState(false);

  const createToken = useMutation({
    mutationFn: async (name: string) =>
      unwrap(await api.POST("/api/v1/api-tokens", { body: { name } })),
    onSuccess: (result) => {
      setCreatedToken({ id: result.id, value: result.token });
      setCopied(false);
      setDialogOpen(false);
      setTokenName("");
      void queryClient.invalidateQueries({ queryKey: queryKeys.tokens });
    },
    onError: (error) => toast.error(errorMessage(error)),
  });

  const revokeToken = useMutation({
    mutationFn: async (id: string) =>
      unwrap(
        await api.DELETE("/api/v1/api-tokens/{token_id}", {
          params: { path: { token_id: id } },
        }),
      ),
    onSuccess: (_, id) => {
      toast.success("Token revoked");
      // Hide the one-time value only when it belongs to the token just revoked.
      setCreatedToken((current) => (current?.id === id ? null : current));
      void queryClient.invalidateQueries({ queryKey: queryKeys.tokens });
    },
    onError: (error) => toast.error(errorMessage(error)),
  });

  function openDialog() {
    setTokenName("");
    setNameError(null);
    setDialogOpen(true);
  }

  async function copyToken() {
    if (!createdToken) return;
    const ok = await copyText(createdToken.value);
    if (ok) {
      setCopied(true);
      toast.success("Token copied");
    } else {
      toast.error("Copying is not available here. Select the token and copy it by hand.");
    }
  }

  async function revoke(id: string, name: string) {
    const ok = await confirm({
      title: `Revoke token ${name}?`,
      description: "Anything that uses it stops working right away. This cannot be undone.",
      confirmLabel: "Revoke token",
      destructive: true,
    });
    if (ok) revokeToken.mutate(id);
  }

  const newTokenButton = canManage ? (
    <Button onClick={openDialog}>
      <Plus /> New token
    </Button>
  ) : null;

  return (
    <div id="tokens" className="scroll-mt-6 space-y-4">
      {createdToken ? (
        <Callout
          tone="warning"
          title="Copy your new token now"
          icon={<KeyRound />}
          action={
            <Button variant="outline" onClick={() => setCreatedToken(null)}>
              I have saved it
            </Button>
          }
        >
          <div className="space-y-3 pt-1">
            <p>You will not see this token again. ORBIT keeps only a hash of it.</p>
            <div className="flex flex-col gap-2 sm:flex-row sm:items-center">
              <code className="block min-w-0 flex-1 select-all break-all rounded-md border bg-card px-3 py-2 font-mono text-xs text-foreground">
                {createdToken.value}
              </code>
              <Button onClick={() => void copyToken()} className="shrink-0">
                {copied ? <Check /> : <Copy />} {copied ? "Copied" : "Copy token"}
              </Button>
            </div>
          </div>
        </Callout>
      ) : null}

      <Section
        title="API tokens"
        count={tokens.data?.length}
        description={
          <>
            Tokens let CI, scripts and other clients call the ORBIT API as you. Send one as a
            bearer token in the Authorization header. A token can never do more than your role.{" "}
            <LearnMore doc="guide/rbac#api-tokens" />
          </>
        }
        actions={newTokenButton}
      >
        <StaleNotice what="This list" query={tokens} />
        {tokens.isLoading ? (
          <ListSkeleton rows={2} />
        ) : tokens.isLoadingError ? (
          <LoadError title="API tokens could not be loaded" query={tokens} />
        ) : tokens.data?.length ? (
          <Card className="overflow-hidden">
            {tokens.data.map((token) => (
              <div
                key={token.id}
                className="flex flex-col gap-2 border-b px-4 py-3.5 last:border-b-0 sm:flex-row sm:items-center sm:justify-between sm:px-5"
              >
                <div className="min-w-0">
                  <div className="flex flex-wrap items-center gap-2">
                    <p className="truncate text-sm font-medium">{token.name}</p>
                    {token.revokedAt ? (
                      <Badge variant="secondary">Revoked</Badge>
                    ) : token.expiresAt && Date.parse(token.expiresAt) <= Date.now() ? (
                      <Badge variant="secondary">Expired</Badge>
                    ) : null}
                  </div>
                  <p className="mt-0.5 flex flex-wrap items-baseline gap-x-4 gap-y-0.5 text-[13px] text-muted-foreground">
                    <span className="font-mono text-xs">{token.tokenPrefix}…</span>
                    {/* Owners and Admins see everyone's tokens: say whose one is. */}
                    {me.data && token.userId !== me.data.user.id ? <span>Acts as {token.userEmail}</span> : null}
                    <span>
                      {token.scopes.length
                        ? `${token.scopes.length} ${token.scopes.length === 1 ? "scope" : "scopes"}`
                        : me.data && token.userId !== me.data.user.id
                          ? "Inherits that person's role"
                          : "Inherits your role"}
                    </span>
                    {/* Created and last used tell apart tokens that share a name and prefix. */}
                    <span title={formatDateTime(token.createdAt)}>Created {formatDate(token.createdAt)}</span>
                    <span title={token.lastUsedAt ? formatDateTime(token.lastUsedAt) : undefined}>
                      {token.revokedAt
                        ? `Revoked ${relativeTime(token.revokedAt)}`
                        : token.lastUsedAt
                          ? `Used ${relativeTime(token.lastUsedAt)}`
                          : "Never used"}
                    </span>
                  </p>
                </div>
                {token.revokedAt || !canManage ? null : (
                  <Button
                    size="sm"
                    variant="ghost"
                    className="shrink-0 self-start text-destructive hover:text-destructive sm:self-auto"
                    onClick={() => void revoke(token.id, token.name)}
                    loading={revokeToken.isPending && revokeToken.variables === token.id}
                  >
                    Revoke
                  </Button>
                )}
              </div>
            ))}
          </Card>
        ) : (
          <EmptyState
            icon={<KeyRound />}
            title="No API tokens yet"
            description={
              canManage
                ? "Create one for CI, scripts or other clients. You see its value once, right after creating it."
                : "Your role cannot create tokens. Ask an owner if you need one."
            }
            action={newTokenButton}
          />
        )}
      </Section>

      <Dialog open={dialogOpen} onOpenChange={setDialogOpen}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>New API token</DialogTitle>
            <DialogDescription>
              The token can do whatever your role can do, unless its scopes are restricted.
            </DialogDescription>
          </DialogHeader>
          <form
            className="space-y-4"
            noValidate
            onSubmit={(event) => {
              event.preventDefault();
              const name = tokenName.trim();
              if (!name) {
                setNameError("Give the token a name, so you know what uses it.");
                document.getElementById("token-name")?.focus();
                return;
              }
              if (!createToken.isPending) createToken.mutate(name);
            }}
          >
            <Field
              label="Name"
              htmlFor="token-name"
              hint="Say what will use it, for example ci-deploy."
              error={nameError ?? undefined}
            >
              <Input
                id="token-name"
                value={tokenName}
                placeholder="For example: ci-deploy"
                required
                autoComplete="off"
                autoFocus
                aria-invalid={nameError ? true : undefined}
                onChange={(event) => {
                  setTokenName(event.target.value);
                  if (nameError) setNameError(null);
                }}
              />
            </Field>
            <DialogFooter>
              <Button type="button" variant="outline" onClick={() => setDialogOpen(false)}>
                Cancel
              </Button>
              <Button type="submit" loading={createToken.isPending}>
                Create token
              </Button>
            </DialogFooter>
          </form>
        </DialogContent>
      </Dialog>
    </div>
  );
}
