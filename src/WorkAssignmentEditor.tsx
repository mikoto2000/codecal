import { useState, type FormEvent } from "react";
import { api } from "./api";
import {
  categoryLabels,
  targetLabel,
  targetUrl,
  workKey,
  type AttributionIndex,
} from "./github-work";
import type { AssignmentChange, Turn, WorkCategory, WorkScope } from "./types";

export function WorkAssignmentEditor({
  turns,
  scope,
  index,
  title,
}: {
  turns: Turn[];
  scope: WorkScope;
  index: AttributionIndex;
  title: string;
}) {
  const assignments = turns.map((turn) => index.assignment(scope, turn));
  const first = assignments[0];
  const mixed = assignments.some(
    (assignment) =>
      assignment?.target_id !== first?.target_id ||
      assignment?.category !== first?.category,
  );
  const current =
    !mixed && first?.target_id != null
      ? index.targets.get(first.target_id)
      : undefined;
  const effective = turns.map(
    (turn) =>
      index.assignment("turn", turn) ?? index.assignment("session", turn),
  );
  const inherited =
    scope === "turn" &&
    !mixed &&
    !first &&
    effective[0]?.target_id != null &&
    effective.every(
      (assignment) => assignment?.target_id === effective[0]?.target_id,
    )
      ? index.targets.get(effective[0].target_id)
      : undefined;
  const [mode, setMode] = useState<AssignmentChange["mode"]>(
    !mixed && first?.target_id === null ? "exclude" : "link",
  );
  const prefill = current ?? inherited;
  const [url, setUrl] = useState(prefill ? targetUrl(prefill) : "");
  const [category, setCategory] = useState<WorkCategory | "">(
    current
      ? (first?.category ?? "")
      : inherited &&
          effective.every(
            (assignment) => assignment?.category === effective[0]?.category,
          )
        ? (effective[0]?.category ?? "")
        : "",
  );
  const [saving, setSaving] = useState(false);
  const [result, setResult] = useState<{ error: boolean; message: string }>();
  const save = async (event: FormEvent) => {
    event.preventDefault();
    setSaving(true);
    setResult(undefined);
    try {
      await api.editAttribution({
        type: "assign",
        scope,
        keys: turns.map((turn) => workKey(scope, turn)),
        change:
          mode === "link"
            ? { mode, url, category: category || null }
            : { mode },
      });
      setResult({ error: false, message: "紐付けを保存しました。" });
    } catch (error) {
      setResult({ error: true, message: String(error) });
    } finally {
      setSaving(false);
    }
  };
  return (
    <details className="work-editor">
      <summary>{title}</summary>
      <form onSubmit={(event) => void save(event)}>
        <fieldset disabled={saving}>
          <legend>{title}</legend>
          <p className="hint">
            {mixed
              ? "ターンごとに個別指定が異なります。"
              : current
                ? `${scope === "session" ? "現在の設定" : "個別指定"} · ${targetLabel(current)}`
                : first?.target_id === null
                  ? "集計対象外"
                  : inherited
                    ? `セッション設定: ${targetLabel(inherited)}`
                    : effective.some(
                          (assignment) => assignment?.target_id != null,
                        )
                      ? "ターンごとのセッション設定を使用中"
                      : "未紐付け"}
            {current &&
              ` · ${first?.category ? categoryLabels[first.category] : "未分類"}`}
          </p>
          {scope === "session" && (
            <p className="hint">
              {turns[0].source === "rei" && !turns[0].native_session_id
                ? "セッション ID が記録されていないため、この実行に適用します。"
                : "個別指定のないターンに適用します。"}
            </p>
          )}
          {turns.length > 1 && (
            <p className="hint">
              このブロックに表示されている {turns.length} ターンに適用します。
            </p>
          )}
          <label>
            操作
            <select
              value={mode}
              onChange={(e) => setMode(e.target.value as typeof mode)}
            >
              <option value="link">Issue・PR に紐付ける</option>
              {scope === "turn" && (
                <option value="exclude">集計対象から外す</option>
              )}
              <option value="clear">
                {scope === "session"
                  ? "紐付けを解除する"
                  : "セッション設定に戻す"}
              </option>
            </select>
          </label>
          {mode === "link" && (
            <>
              <label>
                GitHub の Issue・PR URL
                <input
                  type="url"
                  required
                  value={url}
                  onChange={(e) => setUrl(e.target.value)}
                  placeholder="https://github.com/owner/repo/issues/1"
                />
              </label>
              <label>
                作業区分
                <select
                  value={category}
                  onChange={(e) =>
                    setCategory(e.target.value as typeof category)
                  }
                >
                  <option value="">未分類</option>
                  {Object.entries(categoryLabels).map(([value, label]) => (
                    <option key={value} value={value}>
                      {label}
                    </option>
                  ))}
                </select>
              </label>
            </>
          )}
          <button type="submit">紐付けを保存</button>
        </fieldset>
        {result && (
          <p role={result.error ? "alert" : "status"}>{result.message}</p>
        )}
      </form>
    </details>
  );
}
