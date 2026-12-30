import { mergeActivityRanges, type IndexedDay, type Segment } from "./calendar";
import type {
  Attribution,
  GithubTarget,
  Turn,
  WorkAssignment,
  WorkCategory,
  WorkKey,
  WorkScope,
} from "./types";

export const categoryLabels: Record<WorkCategory, string> = {
  design: "設計",
  implementation: "実装・テスト",
  review: "レビュー",
};

export const sourceLabel = (turn: Turn) =>
  turn.source === "claude"
    ? "Claude Code"
    : turn.source === "rei"
      ? "れい"
      : "Codex";

export const targetLabel = (target: GithubTarget) =>
  `${target.owner}/${target.repo} ${target.kind === "issue" ? "Issue" : "PR"} #${target.number}`;

export const targetUrl = (target: GithubTarget) =>
  `https://github.com/${target.owner}/${target.repo}/${target.kind === "issue" ? "issues" : "pull"}/${target.number}`;

export const workKey = (scope: WorkScope, turn: Turn): WorkKey => ({
  source: turn.source ?? "codex",
  work_id:
    scope === "turn"
      ? turn.id
      : turn.source === "rei" && turn.native_session_id != null
        ? `native:${turn.native_session_id}`
        : turn.session_id,
});

const assignmentKey = (scope: WorkScope, key: WorkKey) =>
  `${scope}:${key.source}:${key.work_id}`;

export function indexAttribution(attribution: Attribution | undefined) {
  const targets = new Map(
    attribution?.targets.map((target) => [target.id, target]),
  );
  const parents = new Map(
    attribution?.parents.map(({ pr_id, issue_id }) => [pr_id, issue_id]),
  );
  const assignments = new Map(
    attribution?.assignments.map((assignment) => [
      assignmentKey(assignment.scope, assignment),
      assignment,
    ]),
  );
  const editKey = (scope: WorkScope, turn: Turn): WorkKey => {
    if (scope === "session" && turn.source === "rei") {
      // A setting saved before Rei reported the conversation belongs to this run.
      const run = { source: turn.source, work_id: turn.session_id };
      if (assignments.has(assignmentKey(scope, run))) return run;
    }
    return workKey(scope, turn);
  };
  return {
    targets,
    parents,
    editKey,
    assignment(scope: WorkScope, turn: Turn): WorkAssignment | undefined {
      return assignments.get(assignmentKey(scope, editKey(scope, turn)));
    },
  };
}

export type AttributionIndex = ReturnType<typeof indexAttribution>;

export type AssignedTurn = {
  turn: Turn;
  category: WorkCategory | null;
  segments: Segment[];
};

type WorkPart = {
  target: GithubTarget;
  turns: Map<string, AssignedTurn>;
};

export type WorkRow = {
  target: GithubTarget;
  parts: Map<number, WorkPart>;
};

// The calendar index already applies project filters and splits at local day
// boundaries. Group the selected segments by each turn's single effective target.
export function collectGithubWork(
  index: AttributionIndex,
  activity: Map<string, IndexedDay>,
  dates: string[],
): WorkRow[] {
  const rows = new Map<number, WorkRow>();
  for (const date of new Set(dates)) {
    for (const segment of activity.get(date)?.segments ?? []) {
      const { turn } = segment;
      const assignment =
        index.assignment("turn", turn) ?? index.assignment("session", turn);
      if (assignment?.target_id == null) continue;
      const target = index.targets.get(assignment.target_id);
      if (!target) continue;
      const parent = index.parents.get(target.id);
      const root =
        (parent === undefined ? undefined : index.targets.get(parent)) ??
        target;
      let row = rows.get(root.id);
      if (!row) {
        row = { target: root, parts: new Map() };
        rows.set(root.id, row);
      }
      let part = row.parts.get(target.id);
      if (!part) {
        part = { target, turns: new Map() };
        row.parts.set(target.id, part);
      }
      const key = assignmentKey("turn", workKey("turn", turn));
      let item = part.turns.get(key);
      if (!item) {
        item = { turn, category: assignment.category, segments: [] };
        part.turns.set(key, item);
      }
      item.segments.push(segment);
    }
  }
  return [...rows.values()].sort((a, b) =>
    targetLabel(a.target).localeCompare(targetLabel(b.target), undefined, {
      numeric: true,
    }),
  );
}

export function workSessions(turns: AssignedTurn[]) {
  const sessions = new Map<string, AssignedTurn[]>();
  for (const item of turns) {
    const key = assignmentKey("session", workKey("session", item.turn));
    const session = sessions.get(key);
    if (session) session.push(item);
    else sessions.set(key, [item]);
  }
  return sessions;
}

export function summarizeGithubWork(turns: AssignedTurn[]) {
  const segments = turns
    .flatMap((item) => item.segments)
    .filter((segment) => !segment.unknown && segment.end > segment.start);
  const totals = (ranges: typeof segments) => {
    const union = mergeActivityRanges(ranges);
    return {
      total_ms: ranges.reduce((sum, s) => sum + s.end - s.start, 0),
      elapsed_ms: union.reduce((sum, s) => sum + s.end - s.start, 0),
      ranges: union,
    };
  };
  const estimate = segments.some((s) => s.turn.source === "claude");
  const all = totals(segments);
  return {
    ...all,
    confirmed: estimate
      ? totals(segments.filter((s) => s.turn.source !== "claude"))
      : all,
    estimate,
    unknown: turns
      .filter(({ turn }) => turn.end === null)
      .map(({ turn }) => turn),
  };
}
