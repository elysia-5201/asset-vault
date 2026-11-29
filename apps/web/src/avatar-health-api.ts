import type { AvatarHealthReport, AvatarLocalBuild, AvatarPlatform } from "@core/avatar-health";
import { request } from "./api";

export function checkAvatarHealth(platform: AvatarPlatform, signal?: AbortSignal): Promise<AvatarHealthReport> {
  return request("POST", "/unity/avatar-health", { platform }, { signal, timeoutMs: 50000 });
}

export function locateAvatarHealthFinding(reportId: string, locator: string, signal?: AbortSignal): Promise<{ ok: true }> {
  return request("POST", "/unity/avatar-health/locate", { reportId, locator }, { signal, timeoutMs: 20000 });
}

export function startAvatarLocalBuild(reportId: string, signal: AbortSignal): Promise<AvatarLocalBuild> {
  return request("POST", "/unity/avatar-health/build", { reportId }, { signal });
}

export function getAvatarLocalBuild(reportId: string, signal: AbortSignal): Promise<AvatarLocalBuild> {
  return request("POST", "/unity/avatar-health/build-status", { reportId }, { signal });
}
