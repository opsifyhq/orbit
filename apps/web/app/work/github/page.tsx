"use client";

import { IssueGuide } from "@/components/work/issue-guide";
import { GITHUB_GUIDE } from "@/lib/issue-guide";

export default function GithubIssuePage() {
  return <IssueGuide host={GITHUB_GUIDE} />;
}
