import { useEffect, useState } from "react";
import { describeError, getSearchIndex, maintainSearchIndex, type SearchIndexState } from "../api";
import { Badge, Section, Spinner } from "./ui";

export function SearchIndexPanel(props: { onRefresh: () => void }) {
  const [index, setIndex] = useState<SearchIndexState | null>(null);
  const [message, setMessage] = useState("");
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    let active = true;
    const load = () => getSearchIndex()
      .then((data) => { if (active) setIndex(data); })
      .catch((error) => { if (active) setMessage(describeError(error)); });
    void load();
    const timer = setInterval(() => { if (document.visibilityState === "visible") void load(); }, 4000);
    return () => { active = false; clearInterval(timer); };
  }, []);

  const act = async (action: Parameters<typeof maintainSearchIndex>[0]) => {
    setBusy(true);
    setMessage("");
    try {
      const result = await maintainSearchIndex(action);
      if ("jobId" in result) setMessage("作业 #" + result.jobId + " 已排队");
      else setIndex(result);
    } catch (error) {
      setMessage(describeError(error));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="hub-raw-scroll">
      <Section
        title="搜索索引状态"
        right={index ? <Badge tone={index.paused ? "warn" : index.failed > 0 ? "bad" : index.pending > 0 ? "busy" : "ok"}>{index.paused ? "已暂停" : index.failed > 0 ? "存在失败" : index.pending > 0 ? "索引中" : "已就绪"}</Badge> : <Spinner />}
      >
        {!index ? (
          <div className="hint"><Spinner /> 正在读取搜索索引状态…</div>
        ) : (
          <div style={{ display: "grid", gap: "10px" }}>
            <div className="pipe-stats">
              <div className="pipe-stat ok"><b>{index.indexed}/{index.total}</b><span>已索引条目</span></div>
              <div className={"pipe-stat" + (index.pending > 0 ? " busy" : "")}><b>{index.pending}</b><span>待处理条目</span></div>
              <div className={"pipe-stat" + (index.failed > 0 ? " bad" : "")}><b>{index.failed}</b><span>索引失败</span></div>
              <div className={"pipe-stat" + (index.contentPending > 0 ? " warn" : "")}><b>{index.contentPending}</b><span>包内待解析</span></div>
            </div>
            {(index.contentFailed > 0 || index.contentLimited > 0 || index.pathLimitedItems > 0) && (
              <div className="notice">
                {index.contentFailed > 0 && <span>包内解析失败 {index.contentFailed} 个 · </span>}
                {(index.contentLimited > 0 || index.pathLimitedItems > 0) && <span>部分大压缩包按上限只索引了部分包内路径</span>}
              </div>
            )}
            <div className="row wrap">
              <button type="button" className="btn" disabled={busy} onClick={() => void act(index.paused ? "resume" : "pause")}>{index.paused ? "继续索引" : "暂停索引"}</button>
              <button type="button" className="btn" disabled={busy} onClick={() => void act("repair")}>增量更新与修复</button>
              <button type="button" className="btn" disabled={busy} onClick={() => void act("rebuild")}>后台重建索引</button>
              <button type="button" className="btn danger" disabled={busy} onClick={() => void act("cancel-rebuild")}>取消重建</button>
              <button type="button" className="btn ghost" disabled={busy} onClick={props.onRefresh}>刷新列表</button>
            </div>
            {message && <div className="hint" role="status">{message}</div>}
          </div>
        )}
      </Section>
    </div>
  );
}
