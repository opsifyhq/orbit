"use client";

import { useEffect, useState } from "react";
import { useRouter } from "next/navigation";
import { useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";

import { type CommitAccess } from "@/components/resource-access-fields";
import { resourceSaveOutcome } from "@/lib/resource-save";
import { SkillForm, type SkillInput } from "@/components/skills/skill-form";
import { PageHeader } from "@/components/ui/page-header";
import { queryKeys } from "@/lib/queries";
import { createSkill, validationDetails } from "@/lib/skills";
import { errorMessage } from "@orbit/api-client";
import { RoleGate } from "@/components/role-gate";

export default function NewSkillPage() {
  const router = useRouter();
  const queryClient = useQueryClient();
  const [submitting, setSubmitting] = useState(false);
  const [serverIssues, setServerIssues] = useState<Array<{ path: string; message: string }>>([]);
  const [prefill, setPrefill] = useState<{ name: string; description: string; content: string; requiredTools?: string[] } | undefined>();

  useEffect(() => {
    if (new URLSearchParams(window.location.search).get("composer") !== "1") return;
    try {
      const raw = window.sessionStorage.getItem("orbit:composer:skill");
      if (raw) {
        const parsed = JSON.parse(raw) as { name?: string; description?: string; content?: string; requiredTools?: string[] };
        setPrefill({ name: parsed.name ?? "", description: parsed.description ?? "", content: parsed.content ?? "", requiredTools: parsed.requiredTools });
      }
    } catch { /* ignore malformed draft */ }
  }, []);

  async function handleSubmit(input: SkillInput, commitAccess: CommitAccess) {
    setSubmitting(true);
    setServerIssues([]);
    try {
      const skill = await createSkill(input);
      const accessSaved = await commitAccess(skill.id);
      await queryClient.invalidateQueries({ queryKey: queryKeys.skills });
      const outcome = resourceSaveOutcome({
        mode: "create",
        saved: "Skill created",
        href: `/skills/${skill.id}`,
        accessSaved,
      });
      toast[outcome.tone](outcome.message);
      if (outcome.href) router.push(outcome.href);
    } catch (error) {
      setServerIssues(validationDetails(error));
      toast.error(errorMessage(error));
    } finally {
      setSubmitting(false);
    }
  }

  return (
    <div className="space-y-6">
      <PageHeader
        back={{ href: "/skills", label: "Skills" }}
        title="New skill"
        description="A SKILL.md package agents load when its description matches their task. Name it, say when to use it and write the instructions; files are optional."
      />
      <RoleGate permission="agents:write" action="create skills">
        <SkillForm
          key={prefill ? "composer-skill" : "new-skill"}
          initial={prefill}
          submitLabel="Create skill"
          submitting={submitting}
          onSubmit={handleSubmit}
          cancelHref="/skills"
          serverIssues={serverIssues}
        />
      </RoleGate>
    </div>
  );
}
