/** Compare dotted numeric versions; a pre-release sorts before its release. */
export function compareVersions(left: string, right: string): number {
  const parse = (value: string) => {
    const [core, pre] = value.replace(/^v/, "").split("-", 2);
    const numbers = core.split(".").map((part) => Number.parseInt(part, 10) || 0);
    return { numbers, pre };
  };
  const a = parse(left);
  const b = parse(right);
  const length = Math.max(a.numbers.length, b.numbers.length);
  for (let index = 0; index < length; index += 1) {
    const delta = (a.numbers[index] ?? 0) - (b.numbers[index] ?? 0);
    if (delta !== 0) return delta < 0 ? -1 : 1;
  }
  if (a.pre === b.pre) return 0;
  if (!a.pre) return 1;
  if (!b.pre) return -1;
  return a.pre < b.pre ? -1 : 1;
}

export type WorkerVersionState = "current" | "outdated" | "newer" | "legacy";

export function workerVersionState(
  version: string | undefined,
  platformVersion: string | undefined,
): WorkerVersionState {
  if (!version) return "legacy";
  if (!platformVersion) return "current";
  const compared = compareVersions(version, platformVersion);
  if (compared < 0) return "outdated";
  if (compared > 0) return "newer";
  return "current";
}
