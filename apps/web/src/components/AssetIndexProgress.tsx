import { useEffect, useRef, useState } from "react";
import { listPipelineTasks } from "../api";
import type { PipelineTask } from "../types";
import { PIPELINE_STAGE_LABEL, progressOf } from "./PipelinePanel";

export function AssetIndexProgress({ assetId, active, onArchiveReady }: {
  assetId: number;
  active: boolean;
  onArchiveReady?: () => void;
}) {
  const [tasks, setTasks] = useState<PipelineTask[]>([]);
  const ready = useRef(onArchiveReady);
  ready.current = onArchiveReady;

  useEffect(() => {
    setTasks([]);
    if (!active) return;
    let closed = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    let archiveWasPending = false;
    const poll = async () => {
      let interval = 3000;
      try {
        const rows = await listPipelineTasks({ assetId, limit: 20 });
        if (closed) return;
        setTasks(rows);
        const archive = rows.find((task) => task.stage === "archive");
        if (archive?.state === "done" && archiveWasPending) ready.current?.();
        archiveWasPending = archive !== undefined && pending(archive);
        if (rows.some(pending)) interval = 1500;
        else interval = 8000;
      } catch { /* Older or briefly unavailable backend; the directory remains usable. */ }
      finally {
        if (!closed) timer = setTimeout(() => {
          if (document.visibilityState === "visible") void poll();
          else timer = setTimeout(visiblePoll, interval);
        }, interval);
      }
    };
    const visiblePoll = () => {
      if (document.visibilityState === "visible") void poll();
      else timer = setTimeout(visiblePoll, 3000);
    };
    void poll();
    return () => { closed = true; clearTimeout(timer); };
  }, [active, assetId]);

  if (!active) return null;
  const task = tasks.find((entry) => entry.state === "running") ?? tasks.find(pending);
  const failed = tasks.find((entry) => entry.state === "failed" && (entry.stage === "archive" || entry.stage === "unitypackage"));
  if (!task) return failed && <div className="hint" role="status">后台解析失败 · {failed.error || "可在流水线重试"}</div>;
  const progress = progressOf(task);
  const determinate = (task.bytes_total ?? 0) > 0 || (task.items_total ?? 0) > 0;
  const label = PIPELINE_STAGE_LABEL[task.stage] ?? "后台索引";
  const state = task.state === "running" ? "正在处理" : task.state === "waiting_retry" ? "等待重试" : "等待解析";
  const remaining = tasks.filter(pending).length;
  return <div className="scan-live-progress" role="status">
    <div className="row wrap">
      <strong>{state} · {label}</strong>
      {progress.text && <span>{progress.text}</span>}
      {remaining > 1 && <span>剩余 {remaining} 个阶段</span>}
    </div>
    {task.state === "running" && <progress aria-label={label} max={100} value={determinate ? progress.pct : undefined} />}
  </div>;
}

function pending(task: PipelineTask) {
  return task.state === "running" || task.state === "queued" || task.state === "waiting_retry";
}
