import { useState, type FormEvent } from "react";
import {
  categoryLabels,
  targetLabel,
  targetUrl,
  type AttributionIndex,
} from "./github-work";
import type {
  AssignmentChange,
  AttributionEdit,
  Turn,
  WorkCategory,
  WorkScope,
} from "./types";

type Draft = {
  mode?: AssignmentChange["mode"];
  url?: string;
  category?: WorkCategory | "";
};

export function WorkAssignmentEditor({
  turns,
  scope,
  index,
  title,
  saving,
  saveAssignment,
}: {
  turns: Turn[];
  scope: WorkScope;
  index: AttributionIndex;
  title: string;
  saving: boolean;
  saveAssignment: (edit: AttributionEdit) => Promise<void>;
}) {
  const keys = turns.map((turn) => index.editKey(scope, turn));
  const reiSessionKey =
    scope === "session" && keys[0]?.source === "rei" ? keys[0].work_id : null;
  const [confirmedReiKey, setConfirmedReiKey] = useState<string | null>(null);
  const needsScopeConfirmation =
    reiSessionKey !== null && reiSessionKey !== confirmedReiKey;
  const runScoped =
    reiSessionKey !== null && reiSessionKey === turns[0].session_id;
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
  const [draft, setDraft] = useState<Draft>({});
  const mode =
    draft.mode ?? (!mixed && first?.target_id === null ? "exclude" : "link");
  const prefill = current ?? inherited;
  const url = draft.url ?? (prefill ? targetUrl(prefill) : "");
  const category =
    draft.category ??
    (current
      ? (first?.category ?? "")
      : inherited &&
          effective.every(
            (assignment) => assignment?.category === effective[0]?.category,
          )
        ? (effective[0]?.category ?? "")
        : "");
  const [result, setResult] = useState<{ error: boolean; message: string }>();
  const save = async (event: FormEvent) => {
    event.preventDefault();
    if (saving || needsScopeConfirmation) return;
    setResult(undefined);
    try {
      await saveAssignment({
        type: "assign",
        scope,
        keys,
        change:
          mode === "link"
            ? { mode, url, category: category || null }
            : { mode },
      });
      setDraft({});
      setResult({ error: false, message: "紐付けを保存しました。" });
    } catch (error) {
      setResult({ error: true, message: String(error) });
    }
  };
  return (
    <details className="work-editor">
      <summary
        onClick={() =>
          setConfirmedReiKey((confirmed) => confirmed ?? reiSessionKey)
        }
      >
        {title}
      </summary>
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
              {runScoped
                ? turns[0].native_session_id == null
                  ? "セッション ID が記録されていないため、この実行に適用します。"
                  : "会話 ID が記録される前に保存した、この実行の設定です。解除すると会話の設定が適用されます。"
                : "個別指定のないターンに適用します。"}
            </p>
          )}
          {inherited && (
            <p className="hint">
              入力した値は保存するまで保持し、未編集の項目には最新のセッション設定を表示します。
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
              onChange={(e) => {
                const mode = e.target.value as AssignmentChange["mode"];
                setDraft((draft) => ({ ...draft, mode }));
              }}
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
                  onChange={(e) => {
                    const url = e.target.value;
                    setDraft((draft) => ({ ...draft, url }));
                  }}
                  placeholder="https://github.com/owner/repo/issues/1"
                />
              </label>
              <label>
                作業区分
                <select
                  value={category}
                  onChange={(e) => {
                    const category = e.target.value as WorkCategory | "";
                    setDraft((draft) => ({ ...draft, category }));
                  }}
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
          {needsScopeConfirmation && (
            <>
              <p role="status">
                入力内容を保持しています。保存範囲が
                {runScoped
                  ? "この実行"
                  : `会話セッション ${turns[0].native_session_id} 全体`}
                に変わりました。
              </p>
              <button
                type="button"
                onClick={() => setConfirmedReiKey(reiSessionKey)}
              >
                {runScoped
                  ? "この実行への適用を確認"
                  : "この会話への適用を確認"}
              </button>
            </>
          )}
          <button type="submit" disabled={needsScopeConfirmation}>
            紐付けを保存
          </button>
        </fieldset>
        {result && (
          <p role={result.error ? "alert" : "status"}>{result.message}</p>
        )}
      </form>
    </details>
  );
}
