import { expect, it } from "vitest";
import { indexActivity } from "./calendar";
import {
  collectGithubWork,
  indexAttribution,
  summarizeGithubWork,
  workKey,
  workSessions,
} from "./github-work";
import type { Attribution, Turn, WorkAssignment, WorkScope } from "./types";

const day = "2026-11-20";
const minute = 60000;
const base = Date.parse(`${day}T10:00:00Z`);

function turn(
  id: string,
  source: Turn["source"],
  start: number,
  end: number | null,
): Turn {
  return {
    id,
    source,
    session_id: `session-${id}`,
    turn_id: id,
    project_id: "alpha",
    start: base + start * minute,
    end: end === null ? null : base + end * minute,
    status: end === null ? "unknown" : "completed",
    prompt: "synthetic",
    tokens: null,
  };
}

const targets: Attribution["targets"] = [
  { id: 1, owner: "demo", repo: "alpha", kind: "issue", number: 39 },
  { id: 2, owner: "demo", repo: "alpha", kind: "pr", number: 39 },
  { id: 3, owner: "demo", repo: "beta", kind: "issue", number: 39 },
];

function assign(
  scope: WorkScope,
  turn: Turn,
  target_id: number | null,
  category: WorkAssignment["category"] = null,
) {
  return { ...workKey(scope, turn), scope, target_id, category };
}

it("keeps an explicitly linked Rei run when its conversation ID arrives", () => {
  const started = turn("late-session", "rei", 0, null);
  const completed = {
    ...started,
    native_session_id: "conversation",
    end: base + 10 * minute,
    status: "completed" as const,
  };
  const sibling = {
    ...turn("sibling", "rei", 5, 15),
    native_session_id: completed.native_session_id,
  };
  const run = assign("session", started, 1, "design");
  const conversation = assign("session", sibling, 3, "review");
  const activity = indexActivity([completed, sibling], "UTC");
  const report = (assignments: WorkAssignment[]) =>
    collectGithubWork(
      indexAttribution({ targets, assignments, parents: [] }),
      activity,
      [day],
    ).map(({ target, parts }) => {
      const items = [...parts.get(target.id)!.turns.values()];
      return {
        issue: target.id,
        turns: items.map(({ turn }) => turn.id),
        minutes: summarizeGithubWork(items).total_ms / minute,
      };
    });
  expect(report([run, conversation])).toEqual([
    { issue: 1, turns: ["late-session"], minutes: 10 },
    { issue: 3, turns: ["sibling"], minutes: 10 },
  ]);
  expect(report([run, conversation, assign("turn", completed, null)])).toEqual([
    { issue: 3, turns: ["sibling"], minutes: 10 },
  ]);
  expect(report([conversation])).toEqual([
    { issue: 3, turns: ["late-session", "sibling"], minutes: 20 },
  ]);
});

it("rolls up related PRs once with overlap, estimates, work categories, and unknown endings", () => {
  const codex = turn("a", "codex", 0, 10);
  const rei = {
    ...turn("b", "rei", 5, 15),
    native_session_id: "conversation",
    project_id: "beta",
  };
  const claude = turn("c", "claude", 12, 16);
  const unknown = {
    ...turn("d", "rei", 24, null),
    native_session_id: "conversation",
    project_id: "beta",
  };
  const unlinked = turn("e", "codex", 16, 20);
  const activity = indexActivity(
    [codex, rei, claude, unknown, unlinked],
    "UTC",
  );
  const assignments = [
    assign("session", codex, 1, "design"),
    assign("session", rei, 1),
    assign("turn", claude, 2, "review"),
  ];
  const report = (attribution: Attribution) =>
    collectGithubWork(indexAttribution(attribution), activity, [day, day]);
  const data = { targets, assignments, parents: [{ pr_id: 2, issue_id: 1 }] };
  const rows = report(data);
  expect(rows.map((row) => row.target.id)).toEqual([1]);
  const direct = [...rows[0].parts.get(1)!.turns.values()];
  const pr = [...rows[0].parts.get(2)!.turns.values()];
  const linked = [...direct, ...pr];
  expect(workSessions(linked).size).toBe(3);
  expect(direct.map(({ category }) => category)).toEqual([
    "design",
    null,
    null,
  ]);
  expect(pr.map(({ turn }) => turn.id)).toEqual(["c"]);
  expect(summarizeGithubWork(linked)).toEqual({
    total_ms: 24 * minute,
    elapsed_ms: 16 * minute,
    ranges: [{ start: base, end: base + 16 * minute }],
    estimate: true,
    confirmed: {
      total_ms: 20 * minute,
      elapsed_ms: 15 * minute,
      ranges: [{ start: base, end: base + 15 * minute }],
    },
    unknown: [unknown],
  });
  expect(activity.get(day)?.turnIds.size).toBe(5);

  // The individual setting wins even when its value explicitly excludes the turn.
  const changed = report({
    ...data,
    parents: [],
    assignments: [
      ...assignments,
      assign("turn", codex, 3),
      assign("turn", unknown, null),
    ],
  });
  expect(changed.map((row) => row.target.id)).toEqual([1, 2, 3]);
  expect(
    [...changed[0].parts.get(1)!.turns.values()].map(({ turn }) => turn.id),
  ).toEqual(["b"]);
  expect(
    report({ ...data, parents: [{ pr_id: 2, issue_id: 3 }] }).map(
      (row) => row.target.id,
    ),
  ).toEqual([1, 3]);
  expect(report(data)[0].parts.get(1)?.turns.size).toBe(3);
});

it("clips at local day boundaries through DST, joins contact, and leaves gaps intact", () => {
  const zone = "America/New_York";
  const dayBefore = "2026-03-07";
  const dstDay = "2026-03-08";
  const nextDay = "2026-03-09";
  const time = Date.parse;
  const crossing = {
    ...turn("crossing", "codex", 0, 0),
    start: time("2026-03-08T04:58:00Z"),
    end: time("2026-03-09T04:02:00Z"),
  };
  const touching = {
    ...turn("touching", "codex", 0, 0),
    start: crossing.end,
    end: time("2026-03-09T04:03:00Z"),
  };
  const gap = {
    ...turn("gap", "claude", 0, 0),
    start: time("2026-03-09T04:06:00Z"),
    end: time("2026-03-09T04:07:00Z"),
  };
  const turns = [crossing, touching, gap];
  const activity = indexActivity(turns, zone);
  const index = indexAttribution({
    targets,
    assignments: turns.map((turn) => assign("turn", turn, 1)),
    parents: [],
  });
  const report = (dates: string[]) => {
    const part = collectGithubWork(index, activity, dates)[0].parts.get(1)!;
    return summarizeGithubWork([...part.turns.values()]);
  };
  expect(report([dstDay])).toMatchObject({
    elapsed_ms: 23 * 60 * minute,
    total_ms: 23 * 60 * minute,
    estimate: false,
    ranges: [
      {
        start: time("2026-03-08T05:00:00Z"),
        end: time("2026-03-09T04:00:00Z"),
      },
    ],
  });
  expect(report([nextDay])).toMatchObject({
    elapsed_ms: 4 * minute,
    total_ms: 4 * minute,
    ranges: [
      { start: time("2026-03-09T04:00:00Z"), end: touching.end },
      { start: gap.start, end: gap.end },
    ],
  });
  expect(report([dayBefore, dstDay, nextDay]).ranges).toEqual([
    { start: crossing.start, end: touching.end },
    { start: gap.start, end: gap.end },
  ]);
});
