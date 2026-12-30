import { useState, type FormEvent } from "react";
import { api } from "./api";
import { formatDuration, localDate, type ActivityRange } from "./calendar";
import {
  categoryLabels,
  sourceLabel,
  summarizeGithubWork,
  targetLabel,
  targetUrl,
  workSessions,
  type WorkRow,
} from "./github-work";
import type { GithubTarget, Project, Turn } from "./types";

function ParentEditor({
  pr,
  parent,
}: {
  pr: GithubTarget;
  parent?: GithubTarget;
}) {
  const [url, setUrl] = useState(parent ? targetUrl(parent) : "");
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState("");
  const save = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const editor = event.currentTarget.closest("details");
    setSaving(true);
    setError("");
    try {
      await api.editAttribution({
        type: "set_parent",
        pr_url: targetUrl(pr),
        issue_url: url.trim() || null,
      });
      if (editor) editor.open = false;
    } catch (error) {
      setError(String(error));
    } finally {
      setSaving(false);
    }
  };
  return (
    <details className="work-editor">
      <summary>集計先 Issue を編集</summary>
      <form onSubmit={(event) => void save(event)}>
        <fieldset disabled={saving}>
          <legend>{targetLabel(pr)} の集計先</legend>
          <label>
            集計先 Issue の URL
            <input
              type="url"
              value={url}
              onChange={(e) => setUrl(e.target.value)}
              placeholder="https://github.com/owner/repo/issues/1"
            />
          </label>
          <p className="hint">空欄で保存すると PR を独立して表示します。</p>
          <button type="submit">集計先を保存</button>
        </fieldset>
        {error && <p role="alert">{error}</p>}
      </form>
    </details>
  );
}

function WorkTimes({
  stats,
  time,
}: {
  stats: ReturnType<typeof summarizeGithubWork>;
  time: (ms: number) => string;
}) {
  const listRanges = (ranges: ActivityRange[]) => (
    <ul>
      {ranges.map(({ start, end }) => (
        <li key={start}>
          {time(start)} 〜 {time(end)}
        </li>
      ))}
    </ul>
  );
  return (
    <>
      {stats.estimate && (
        <details>
          <summary>
            確定区間のみ · 延べ {formatDuration(stats.confirmed.total_ms)} · 実{" "}
            {formatDuration(stats.confirmed.elapsed_ms)}
          </summary>
          {listRanges(stats.confirmed.ranges)}
        </details>
      )}
      {stats.ranges.length > 0 && (
        <details>
          <summary>実稼働時間帯{stats.estimate && "（推定を含む）"}</summary>
          {listRanges(stats.ranges)}
        </details>
      )}
      {stats.unknown.length > 0 && (
        <details>
          <summary>終了不明の開始時刻 ({stats.unknown.length}件)</summary>
          <ul>
            {stats.unknown.map((turn) => (
              <li key={turn.id}>
                {time(turn.start)} · {sourceLabel(turn)}
              </li>
            ))}
          </ul>
        </details>
      )}
    </>
  );
}

export function GithubWorkView({
  rows,
  dates,
  projects,
  zone,
  openTurn,
}: {
  rows: WorkRow[];
  dates: string[];
  projects: Map<string, Project>;
  zone: string;
  openTurn: (turn: Turn) => void;
}) {
  const time = (ms: number) =>
    localDate(ms, zone).toFormat("yyyy-MM-dd HH:mm:ss ZZ");
  const projectName = (id: string) => projects.get(id)?.name ?? id;
  return (
    <section className="github-work" aria-labelledby="github-work-title">
      <h2 id="github-work-title">Issue・PR の稼働時間</h2>
      <p className="hint">
        {dates[0]}
        {dates.length > 1 && ` 〜 ${dates.at(-1)}`} · {zone} ·
        選択中のプロジェクト
      </p>
      {rows.length === 0 && (
        <p>
          この期間に紐付けられた作業はありません。カレンダーの作業詳細から登録できます。
        </p>
      )}
      {rows.map(({ target, parts }) => {
        const turns = [...parts.values()].flatMap((part) => [
          ...part.turns.values(),
        ]);
        const stats = summarizeGithubWork(turns);
        const projects = [
          ...new Set(turns.map(({ turn }) => projectName(turn.project_id))),
        ];
        return (
          <details key={target.id} className="github-work-row">
            <summary>
              <strong>{targetLabel(target)}</strong>
              <span className="work-totals">
                延べ {formatDuration(stats.total_ms)} · 実{" "}
                {formatDuration(stats.elapsed_ms)}
                {stats.estimate && "（推定を含む）"}
                {stats.unknown.length > 0 &&
                  ` · 終了不明 ${stats.unknown.length}件`}
              </span>
              <small>
                {projects.join("、")} · {workSessions(turns).size} セッション
              </small>
            </summary>
            <div className="github-work-details">
              <WorkTimes stats={stats} time={time} />
              {[...parts.values()].map((part) => {
                const isPr = part.target.kind === "pr";
                const nested = part.target.id !== target.id;
                const items = [...part.turns.values()];
                const partStats = nested ? summarizeGithubWork(items) : null;
                return (
                  <section key={part.target.id} className="github-work-part">
                    {(nested || parts.size > 1) && (
                      <h3>
                        {nested
                          ? targetLabel(part.target)
                          : "Issue に直接紐付いた作業"}
                      </h3>
                    )}
                    {partStats && (
                      <>
                        <p>
                          延べ {formatDuration(partStats.total_ms)} · 実{" "}
                          {formatDuration(partStats.elapsed_ms)}
                          {partStats.estimate && "（推定を含む）"}
                          {partStats.unknown.length > 0 &&
                            ` · 終了不明 ${partStats.unknown.length}件`}
                        </p>
                        <WorkTimes stats={partStats} time={time} />
                      </>
                    )}
                    {isPr && (
                      <ParentEditor
                        pr={part.target}
                        parent={nested ? target : undefined}
                      />
                    )}
                    {[...workSessions(items)].map(([key, session]) => {
                      const first = session[0].turn;
                      return (
                        <section key={key} className="github-work-session">
                          <h4>
                            {sourceLabel(first)} ·{" "}
                            {first.source === "rei" &&
                            first.native_session_id == null
                              ? `実行 ${first.turn_id}（セッション ID なし）`
                              : `セッション ${first.native_session_id ?? first.session_id}`}
                          </h4>
                          <div className="day-turns">
                            {session.map(({ turn, category, segments }) => (
                              <button
                                key={turn.id}
                                onClick={() => openTurn(turn)}
                              >
                                <span>
                                  {time(segments[0].start)} ·{" "}
                                  {projectName(turn.project_id)} ·{" "}
                                  {category
                                    ? categoryLabels[category]
                                    : "未分類"}
                                  {turn.end === null
                                    ? " · 終了不明"
                                    : turn.source === "claude"
                                      ? " · 推定"
                                      : ""}
                                </span>
                                <strong>
                                  ターン詳細を開く · {turn.turn_id}
                                </strong>
                              </button>
                            ))}
                          </div>
                        </section>
                      );
                    })}
                  </section>
                );
              })}
            </div>
          </details>
        );
      })}
    </section>
  );
}
