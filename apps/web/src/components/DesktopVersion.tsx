import { useEffect, useState } from "react";
import { describeError, getHealth } from "../api";
import { useI18n } from "../i18n";
import type { HealthResponse } from "../types";

export function DesktopVersion() {
  const { t, formatDateTime } = useI18n();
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
      <summary>{t("version.title")}{health ? ` · ${build?.version ?? health.version}` : ""}</summary>
      {error && <div className="hint">{error}</div>}
      {!health && !error && <div className="hint">{t("common.loading")}</div>}
      {health && !build && <div className="hint">{t("version.noBuild")}</div>}
      {build && (
        <dl>
          {build.update && <><dt>{t("version.updateBatch")}</dt><dd>{build.update}</dd></>}
          {build.builtAt && builtAt && Number.isFinite(builtAt.getTime()) && <><dt>{t("version.builtAt")}</dt><dd>{formatDateTime(build.builtAt)}</dd></>}
          {build.commit && <><dt>{t("version.commit")}</dt><dd className="mono" title={build.commit}>{build.commit.slice(0, 12)}{build.dirty ? t("version.dirty") : ""}</dd></>}
          {build.platform && build.arch && <><dt>{t("version.env")}</dt><dd>{build.platform} / {build.arch}</dd></>}
          {build.serverSha256 && <><dt>{t("version.serverSha")}</dt><dd className="mono" style={{ overflowWrap: "anywhere" }}>{build.serverSha256}</dd></>}
        </dl>
      )}
    </details>
  );
}
