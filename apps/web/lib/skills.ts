import type { SkillInput } from "@/components/skills/skill-form";
import { api } from "@/lib/api";
import { unwrap } from "@/lib/queries";
import type { NewItemAccess } from "./resource-save";

export async function createSkill(input: SkillInput, access?: NewItemAccess) {
  return unwrap(await api.POST("/api/v1/skills", { params: { query: access }, body: input }));
}

/** `expectedVersion` refuses the save (409) when someone saved a newer version meanwhile. */
export async function updateSkill(id: string, input: SkillInput, expectedVersion?: number) {
  const { name, description, content, files, requiredTools } = input;
  return unwrap(
    await api.PATCH("/api/v1/skills/{skill_id}", {
      params: { path: { skill_id: id } },
      body: { name, description, content, files, requiredTools, expectedVersion },
    }),
  );
}

export async function deleteSkill(id: string) {
  return unwrap(await api.DELETE("/api/v1/skills/{skill_id}", { params: { path: { skill_id: id } } }));
}

export { validationDetails } from "@/lib/http";
