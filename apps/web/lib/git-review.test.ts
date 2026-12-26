import assert from "node:assert/strict";
import { test } from "node:test";

import {
  decisionSentence,
  checkView,
  endedEarly,
  fileGap,
  isGenerated,
  modeChange,
  patchRows,
  reviewGaps,
  totalsLine,
  visibleParts,
  visibleText,
  type ApprovalReview,
  type ReviewFile,
} from "./git-review.ts";

const file = (over: Partial<ReviewFile> = {}): ReviewFile => ({
  path: "src/a.ts",
  change: "modified",
  kind: "text",
  oldMode: "100644",
  newMode: "100644",
  oldId: "a".repeat(40),
  newId: "b".repeat(40),
  additions: 1,
  deletions: 1,
  patch: "@@ -1 +1 @@\n-a\n+b\n",
  ...over,
});

test("invisible and reordering characters are written out", () => {
  const shown = visibleText("ok\u202e/* admin */\u200b\tend\u0007");
  assert.equal(shown.text, "ok⟨U+202E⟩/* admin */⟨U+200B⟩\tend⟨U+0007⟩");
  assert.equal(shown.hidden, 3);
  assert.deepEqual(visibleText("plain text"), { text: "plain text", hidden: 0 });
});

test("tag characters and other invisible characters are written out too", () => {
  assert.deepEqual(visibleText("a\u{E0041}b"), { text: "a⟨U+E0041⟩b", hidden: 1 });
  // Arabic letter mark, Mongolian separator, Hangul fillers, joiner, variation selectors, controls.
  for (const code of [0x61c, 0x180e, 0x115f, 0x1160, 0x3164, 0xffa0, 0x34f, 0x2065, 0xfe00, 0xe0100, 0x85, 0xfff9]) {
    const mark = `⟨U+${code.toString(16).toUpperCase().padStart(4, "0")}⟩`;
    assert.deepEqual(visibleText(`a${String.fromCodePoint(code)}b`), { text: `a${mark}b`, hidden: 1 });
  }
  // What can be seen stays as it is, right-to-left text included.
  const seen = "é ü 日本語 שלום العربية \u0600 😀 ⚠ a\tb\nc";
  assert.deepEqual(visibleText(seen), { text: seen, hidden: 0 });
});

test("Windows line ends are line ends, a lone carriage return is written out", () => {
  assert.deepEqual(visibleText("a\r\nb\rc"), { text: "a\nb⟨U+000D⟩c", hidden: 1 });
});

test("text for display splits into parts, and written-out characters have words", () => {
  assert.deepEqual(visibleParts("plain"), [{ text: "plain" }]);
  assert.deepEqual(visibleParts("a\u202eb\u{E0041}\u{E0042}"), [
    { text: "a" },
    { text: "⟨U+202E⟩", words: "invisible character U+202E" },
    { text: "b" },
    { text: "⟨U+E0041⟩⟨U+E0042⟩", words: "2 invisible characters U+E0041 U+E0042" },
    { text: "" },
  ]);
});

test("the head of a hunk and a note cannot hide characters either", () => {
  const rows = patchRows("@@ -1 +1 @@ fn a\u202e()\n+x\n\\ No newline\u200b\n");
  assert.deepEqual(rows.map((row) => [row.kind, row.text, row.hidden]), [
    ["hunk", "@@ -1 +1 @@ fn a⟨U+202E⟩()", 1],
    ["add", "x", 0],
    ["note", "No newline⟨U+200B⟩", 1],
  ]);
});

test("a patch becomes numbered rows", () => {
  const rows = patchRows("@@ -3,3 +3,4 @@\n one\n-two\n+2\n+2b\n three\n\\ No newline at end of file\n");
  assert.deepEqual(
    rows.map((r) => [r.kind, r.oldLine, r.newLine, r.text]),
    [
      ["hunk", undefined, undefined, "@@ -3,3 +3,4 @@"],
      ["context", 3, 3, "one"],
      ["del", 4, undefined, "two"],
      ["add", undefined, 4, "2"],
      ["add", undefined, 5, "2b"],
      ["context", 5, 6, "three"],
      ["note", undefined, undefined, "No newline at end of file"],
    ],
  );
  // A line that itself starts with a diff marker stays content.
  assert.deepEqual(
    patchRows("@@ -1 +1 @@\n--- old\n+++ new\n").map((r) => [r.kind, r.text]),
    [["hunk", "@@ -1 +1 @@"], ["del", "-- old"], ["add", "++ new"]],
  );
  assert.equal(patchRows("@@ -0,0 +1 @@\n+x\u202ey\n")[1].hidden, 1);
  assert.deepEqual(patchRows(""), []);
});

test("generated files are recognised by path, never by repository attributes", () => {
  for (const path of ["pnpm-lock.yaml", "web/package-lock.json", "Cargo.lock", "dist/app.js", "a/vendor/x.go", "app.min.js", "x.js.map", "__snapshots__/a.snap"]) {
    assert.equal(isGenerated(path), true, path);
  }
  for (const path of ["src/build.ts", "docs/lock.md", "distribution/readme.md", "vendor.ts"]) {
    assert.equal(isGenerated(path), false, path);
  }
});

test("only a fully shown file has no gap", () => {
  assert.equal(fileGap(file()), null);
  assert.equal(fileGap(file({ patch: "" })), null);
  assert.match(fileGap(file({ kind: "binary", patch: null, withheld: "binary" })) ?? "", /Binary/);
  assert.match(fileGap(file({ patch: null, withheld: "too_large" })) ?? "", /too large/);
  assert.match(fileGap(file({ redacted: true })) ?? "", /credential/);
  // Removing a file, a mode change and a submodule pointer need no content.
  assert.equal(fileGap(file({ change: "deleted", kind: "binary", patch: null, withheld: "binary", newId: null })), null);
  assert.equal(fileGap(file({ patch: null, newId: "a".repeat(40) })), null);
  assert.equal(fileGap(file({ kind: "submodule", patch: null, oldMode: "160000", newMode: "160000" })), null);
  assert.match(fileGap(file({ kind: "submodule", patch: null, oldMode: "160000" })) ?? "", /swapped/);
});

test("mode changes are named", () => {
  assert.equal(modeChange(file()), null);
  assert.equal(modeChange(file({ newMode: "100755" })), "now executable");
  assert.equal(modeChange(file({ oldMode: "100755" })), "no longer executable");
  assert.equal(modeChange(file({ newMode: "120000" })), "now a symbolic link");
  assert.equal(modeChange(file({ change: "added", oldMode: null })), null);
});

test("totals name what they cannot count", () => {
  assert.equal(totalsLine([file(), file({ additions: 4, deletions: 0 })]), "2 files, +5 −1");
  assert.equal(
    totalsLine([file(), file({ additions: null, deletions: null })], 2),
    "2 files, +1 −1, 1 without line counts, 2 more not listed",
  );
});

test("only a pass on this commit reads as passed", () => {
  const check = (state: string, over = {}) => checkView({ check: "node-test-v1", state, ...over });
  assert.deepEqual(check("passed"), { label: "Passed", tone: "success", detail: "on this commit" });
  assert.equal(check("other_revision", { commit: "c".repeat(40) }).detail, "passed on cccccccccccc, an earlier commit");
  assert.equal(check("missing").tone, "warning");
  // A worker without the check's toolchain reports Missing too (#709).
  assert.match(check("missing").detail, /no toolchain/);
  assert.deepEqual(check("failed", { exitCode: 2 }), { label: "Failed", tone: "destructive", detail: "exit code 2" });
  assert.equal(check("timed_out").label, "Timed out");
});

test("gaps list everything a reviewer was not shown", () => {
  const review = (evidence: ApprovalReview["evidence"]) => ({ evidence }) as ApprovalReview;
  assert.deepEqual(reviewGaps(review(null)), ["The worker supplied no diff for this request."]);
  const base = { version: 1, digest: "d", base: "a", target: "b" };
  assert.deepEqual(reviewGaps(review({ ...base, files: [file()], filesOmitted: 0 })), []);
  assert.deepEqual(
    reviewGaps(
      review({ ...base, files: [file(), file({ path: "logo.png", kind: "binary", patch: null, withheld: "binary" })], filesOmitted: 1 }),
    ),
    ["1 changed file is not listed.", "logo.png: Binary content cannot be shown here."],
  );
  // A file name cannot hide characters either.
  assert.deepEqual(
    reviewGaps(review({ ...base, files: [file({ path: "a\u202egnp.sh", kind: "binary", patch: null, withheld: "binary" })], filesOmitted: 0 })),
    ["a⟨U+202E⟩gnp.sh: Binary content cannot be shown here."],
  );
});

test("an approval that ended before its deadline was withdrawn", () => {
  const at = (minutes: number) => new Date(Date.UTC(2026, 0, 1, 0, minutes)).toISOString();
  assert.equal(endedEarly({ status: "expired", decidedAt: at(1), expiresAt: at(5) }), true);
  assert.equal(endedEarly({ status: "expired", decidedAt: at(5), expiresAt: at(5) }), false);
  assert.equal(endedEarly({ status: "rejected", decidedAt: at(1), expiresAt: at(5) }), false);
});

test("the decision names a merge request on GitLab and a pull request on GitHub", () => {
  const target = { branch: "orbit/7", base: "main", repository: "acme/platform/app" };
  assert.match(decisionSentence({ ...target, operation: "merge_requests.create" }), /opens a merge request from orbit\/7 into main on acme\/platform\/app\. It does not merge it\./);
  assert.match(decisionSentence({ ...target, operation: "pulls.create" }), /opens a pull request from orbit\/7 into main/);
  assert.match(decisionSentence({ ...target, operation: "repo.push" }), /pushes exactly this commit to orbit\/7/);
  assert.match(decisionSentence({ ...target, operation: "repo.deliver", codeHost: "gitlab" }),
    /creates exactly this commit, pushes it to orbit\/7 on acme\/platform\/app and opens a merge request into main\. This one decision covers the three steps/);
  assert.match(decisionSentence({ ...target, operation: "repo.deliver", codeHost: "github" }), /opens a pull request into main/);
});
