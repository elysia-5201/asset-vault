import type { ProjectTimelineFilePreview, ProjectTimelineHistory, ProjectTimelineJob, ProjectTimelineOperation } from "@core/project-timeline";
import { request } from "./api";

export type { ProjectSnapshot, ProjectTimelineDiff, ProjectTimelineFilePreview, ProjectTimelineHistory, ProjectTimelineJob, ProjectTimelineOperation } from "@core/project-timeline";
export { canPreviewTimelineFile } from "@core/project-timeline";

export function registerTimelineProject(path: string): Promise<{ id: number }> {
  return request("POST", "/project-timeline/register", { path });
}

export function listProjectSnapshots(projectId: number, signal?: AbortSignal): Promise<ProjectTimelineHistory> {
  return request("GET", `/projects/${projectId}/timeline`, undefined, { signal });
}

export function startProjectTimelineJob(projectId: number, operation: ProjectTimelineOperation, signal?: AbortSignal): Promise<ProjectTimelineJob> {
  return request("POST", `/projects/${projectId}/timeline/jobs`, operation, signal ? { signal } : undefined);
}

export function getProjectTimelineJob(projectId: number, jobId: string, signal?: AbortSignal): Promise<ProjectTimelineJob> {
  return request("GET", `/projects/${projectId}/timeline/jobs/${encodeURIComponent(jobId)}`, undefined, { signal });
}

export function getProjectTimelineFilePreview(projectId: number, jobId: string, path: string, signal?: AbortSignal): Promise<ProjectTimelineFilePreview> {
  const query = new URLSearchParams({ path });
  return request("GET", "/projects/" + projectId + "/timeline/jobs/" + encodeURIComponent(jobId) + "/file?" + query, undefined, { signal });
}
