import { useState } from "react";
import type { AgentGoal, AgentGoalPhase, AgentGoalStepStatus } from "../../types";
import { useWorkbenchT } from "../../i18n/modules/workbench";

export type AgentGoalBarProps = {
  goal: AgentGoal;
  busy?: boolean;
  onTogglePause: () => void;
  onClearGoal: () => void;
};

function phaseLabelKey(phase: AgentGoalPhase) {
  switch (phase) {
    case "active":
      return "ag.goalPhaseActive";
    case "paused":
      return "ag.goalPhasePaused";
    case "blocked":
      return "ag.goalPhaseBlocked";
    case "complete":
      return "ag.goalPhaseComplete";
  }
}

function stepStatusIcon(status: AgentGoalStepStatus): string {
  switch (status) {
    case "done":
      return "✓";
    case "in_progress":
      return "▶";
    case "blocked":
      return "⚠";
    case "skipped":
      return "↷";
    case "pending":
    default:
      return "○";
  }
}

export function AgentGoalBar(props: AgentGoalBarProps) {
  const { goal, busy = false, onTogglePause, onClearGoal } = props;
  const tw = useWorkbenchT();
  const [expanded, setExpanded] = useState(false);

  const steps = Array.isArray(goal.steps) ? goal.steps : [];
  const total = steps.length;
  const doneCount = steps.filter((s) => s.status === "done" || s.status === "skipped").length;
  const pct = total > 0 ? Math.round((doneCount / total) * 100) : goal.phase === "complete" ? 100 : 0;
  const canTogglePause = goal.phase === "active" || goal.phase === "paused";

  return (
    <div className={`agent-goal-bar phase-${goal.phase}${expanded ? " expanded" : ""}`}>
      <div className="agent-goal-head">
        <button
          type="button"
          className="agent-goal-summary-btn"
          onClick={() => setExpanded((v) => !v)}
          aria-expanded={expanded}
          title={expanded ? tw("ag.goalCollapse") : tw("ag.goalExpand")}
        >
          <span className={`agent-goal-badge phase-${goal.phase}`}>
            {tw(phaseLabelKey(goal.phase))}
          </span>
          <span className={"agent-goal-objective" + (expanded ? " full" : "")}>
            {goal.objective}
          </span>
          {total > 0 && (
            <span className="agent-goal-count">
              {doneCount}/{total}
            </span>
          )}
          <span className="agent-goal-chevron" aria-hidden="true">
            {expanded ? "▴" : "▾"}
          </span>
        </button>

        <div className="agent-goal-actions">
          {canTogglePause && (
            <button
              type="button"
              className="btn tiny ghost"
              disabled={busy}
              onClick={onTogglePause}
              title={goal.phase === "active" ? tw("ag.goalPause") : tw("ag.goalResume")}
            >
              {goal.phase === "active" ? `⏸ ${tw("ag.goalPause")}` : `▶ ${tw("ag.goalResume")}`}
            </button>
          )}
          <button
            type="button"
            className="btn tiny ghost"
            disabled={busy}
            onClick={onClearGoal}
            title={tw("ag.goalClear")}
            aria-label={tw("ag.goalClear")}
          >
            ×
          </button>
        </div>
      </div>

      <div className="agent-goal-progress" aria-hidden="true">
        <div
          className={`agent-goal-progress-fill phase-${goal.phase}`}
          style={{ width: `${Math.max(pct, goal.phase === "active" && pct === 0 ? 4 : 0)}%` }}
        />
      </div>

      {expanded && steps.length > 0 && (
        <ul className="agent-goal-steps">
          {steps.map((step) => (
            <li key={step.id} className={`agent-goal-step status-${step.status}`}>
              <span className={`agent-goal-step-icon status-${step.status}`} aria-hidden="true">
                {stepStatusIcon(step.status)}
              </span>
              <div className="agent-goal-step-body">
                <div className="agent-goal-step-title">{step.title}</div>
                {step.note && <div className="agent-goal-step-note">{step.note}</div>}
              </div>
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}
