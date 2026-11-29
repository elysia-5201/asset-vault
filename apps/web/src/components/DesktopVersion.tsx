import { useEffect, useState } from "react";
import { describeError, getHealth } from "../api";
import type { HealthResponse } from "../types";

export function DesktopVersion() {
  const [health, setHealth] = useState<HealthResponse>();
  const [error, setError] = useState("");
  useEffect(() => {
    let closed = false;
    void getHealth().then(
      (result) => { if (!closed) setHealth(result); },
      (cause: unknown) => { if (!closed) setError(describeError(cause)); },
    );
    return () => { closed = true; };
  }, []);

  const build = health?.build;
  const builtAt = build?.builtAt ? new Date(build.builtAt) : null;
  return (
    <details className="section">
      <summary>应用版本{health ? ` · ${build?.version ?? health.version}` : ""}</summary>
      {error && <div className="hint">{error}</div>}
      {!health && !error && <div className="hint">正在读取…</div>}
      {health && !build && <div className="hint">当前实例未提供构建记录。</div>}
      {build && (
        <dl>
          {build.update && <><dt>更新批次</dt><dd>{build.update}</dd></>}
          {builtAt && Number.isFinite(builtAt.getTime()) && <><dt>构建时间</dt><dd>{builtAt.toLocaleString()}</dd></>}
          {build.commit && <><dt>源码提交</dt><dd className="mono" title={build.commit}>{build.commit.slice(0, 12)}{build.dirty ? " · 含未提交改动" : ""}</dd></>}
          {build.platform && build.arch && <><dt>构建环境</dt><dd>{build.platform} / {build.arch}</dd></>}
          {build.serverSha256 && <><dt>服务包 SHA-256</dt><dd className="mono" style={{ overflowWrap: "anywhere" }}>{build.serverSha256}</dd></>}
        </dl>
      )}
    </details>
  );
}
