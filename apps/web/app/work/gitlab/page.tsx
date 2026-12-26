"use client";

import { IssueGuide } from "@/components/work/issue-guide";
import { GITLAB_GUIDE } from "@/lib/issue-guide";

export default function GitlabIssuePage() {
  return <IssueGuide host={GITLAB_GUIDE} />;
}
