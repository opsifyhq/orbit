/**
 * Pairs a unified line diff into side-by-side rows. Kept free of React and the API client
 * so `node --test` can import it.
 */

export interface DiffLineLike {
  op: string;
  text: string;
  oldLine?: number | null;
  newLine?: number | null;
}

export interface SideCell {
  line: number | null;
  text: string;
  /** `equal`, `delete` (left) or `insert` (right). */
  op: string;
}

export interface SideRow {
  left: SideCell | null;
  right: SideCell | null;
}

/**
 * Equal lines sit on both sides. A run of deletions followed by insertions is paired
 * line by line, so a changed line shows its old text on the left and its new text on the
 * right; the longer side keeps the extra lines with an empty cell opposite.
 */
export function sideBySide(lines: DiffLineLike[]): SideRow[] {
  const rows: SideRow[] = [];
  let index = 0;
  while (index < lines.length) {
    const line = lines[index];
    if (line.op === "equal") {
      rows.push({
        left: { line: line.oldLine ?? null, text: line.text, op: "equal" },
        right: { line: line.newLine ?? null, text: line.text, op: "equal" },
      });
      index += 1;
      continue;
    }
    const deleted: DiffLineLike[] = [];
    const inserted: DiffLineLike[] = [];
    while (index < lines.length && lines[index].op === "delete") deleted.push(lines[index++]);
    while (index < lines.length && lines[index].op === "insert") inserted.push(lines[index++]);
    const count = Math.max(deleted.length, inserted.length);
    for (let row = 0; row < count; row += 1) {
      const old = deleted[row];
      const added = inserted[row];
      rows.push({
        left: old ? { line: old.oldLine ?? null, text: old.text, op: "delete" } : null,
        right: added ? { line: added.newLine ?? null, text: added.text, op: "insert" } : null,
      });
    }
  }
  return rows;
}

/**
 * Collapses long runs of unchanged lines, keeping `context` lines around each change.
 * Returns the indexes to show, with `null` marking a gap.
 */
export function visibleIndexes(ops: string[], context = 3): Array<number | null> {
  const keep = new Array<boolean>(ops.length).fill(false);
  ops.forEach((op, index) => {
    if (op === "equal") return;
    for (let near = Math.max(0, index - context); near <= Math.min(ops.length - 1, index + context); near += 1) {
      keep[near] = true;
    }
  });
  const result: Array<number | null> = [];
  keep.forEach((shown, index) => {
    if (shown) result.push(index);
    else if (result.at(-1) !== null) result.push(null);
  });
  // A trailing or leading gap still marks hidden lines; a diff without changes shows none.
  return ops.some((op) => op !== "equal") ? result : [];
}
