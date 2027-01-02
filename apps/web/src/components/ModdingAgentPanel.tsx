import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import {
  ApiError,
  clearAgentGoal,
  createAgentThread,
  deleteAgentThread,
  describeError,
  getAgentMessages,
  getAgentQuota,
  getSettings,
  listAgentSkills,
  listAgentThreads,
  renameAgentThread,
  updateAgentGoal,
  updateSettings,
} from "../api";
import {
  estimateTokens,
  formatTokenCount,
  getAiProviderPreset,
  getModelCapabilities,
  localizeAiProvider,
} from "../ai-providers";
import type {
  AgentAttachment,
  AgentMessage,
  AgentQuotaResponse,
  AgentSkill,
  AgentThread,
  AiProviderSavedProfile,
  UnityWritePolicy,
} from "../types";
import { useI18n } from "../i18n";
import { useWorkbenchT } from "../i18n/modules/workbench";
import {
  currencySymbol,
  normalizePathKey,
  readPinnedSkills,
  savePinnedSkills,
  type ModdingAgentPanelProps,
} from "./modding/agentRenderers";
import { useAgentStream } from "./modding/useAgentStream";
import { AgentHeader } from "./modding/AgentHeader";
import { AgentSkillsDrawer } from "./modding/AgentSkillsDrawer";
import { AgentSceneBackupsDrawer } from "./modding/AgentSceneBackupsDrawer";
import { AgentGoalBar } from "./modding/AgentGoalBar";
import { AgentMessageList } from "./modding/AgentMessageList";
import { AgentComposer } from "./modding/AgentComposer";

export function ModdingAgentPanel(props: ModdingAgentPanelProps) {
  const {
    projectPath,
    projectName,
    unityConnected,
    selectedItemId,
    selectedItemTitle,
    activeAvatarName,
    pendingAttachItem,
    onClearPendingAttachItem,
    pendingPrompt,
    onClearPendingPrompt,
    onOpenInspectItem,
    onOpenAiSettings,
    configRefreshKey,
    onToast,
  } = props;
  const { t, locale } = useI18n();
  const tw = useWorkbenchT();
  const twRef = useRef(tw);
  twRef.current = tw;
  const projectKey = useMemo(() => normalizePathKey(projectPath), [projectPath]);
  const displayProject = projectName.trim() || (unityConnected ? tw("ag.currentProject") : t("agent.noProject"));

  const [threads, setThreads] = useState<AgentThread[]>([]);
  const [activeThreadId, setActiveThreadId] = useState<number | null>(null);
  const [messages, setMessages] = useState<AgentMessage[]>([]);
  const [loadingThreads, setLoadingThreads] = useState(false);
  const [loadingMessages, setLoadingMessages] = useState(false);

  const [configReady, setConfigReady] = useState(true);
  const [providerId, setProviderId] = useState("");
  const [modelName, setModelName] = useState("");
  const [unityWritePolicy, setUnityWritePolicy] = useState<UnityWritePolicy>("readonly");
  const [savingWriteToggle, setSavingWriteToggle] = useState(false);

  // Quick provider/model switcher & preferences popover
  const [savedProviders, setSavedProviders] = useState<Record<string, AiProviderSavedProfile>>({});
  const [modelMenuOpen, setModelMenuOpen] = useState(false);
  const [switchingModel, setSwitchingModel] = useState(false);
  const [prefsOpen, setPrefsOpen] = useState(false);
  const [autoSnapshot, setAutoSnapshot] = useState(true);
  const [savingAutoSnapshot, setSavingAutoSnapshot] = useState(false);
  const [customInstructions, setCustomInstructions] = useState("");
  const [customInstructionsDraft, setCustomInstructionsDraft] = useState("");
  const [savingCustomInstructions, setSavingCustomInstructions] = useState(false);
  const [ctxWarnDismissed, setCtxWarnDismissed] = useState(false);
  const modelMenuRef = useRef<HTMLDivElement | null>(null);
  const prefsMenuRef = useRef<HTMLDivElement | null>(null);

  // Thread rename, delete & goal
  const [editingTitle, setEditingTitle] = useState(false);
  const [titleDraft, setTitleDraft] = useState("");
  const [savingTitle, setSavingTitle] = useState(false);
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [deletingThread, setDeletingThread] = useState(false);
  const [creatingThread, setCreatingThread] = useState(false);
  const [goalBusy, setGoalBusy] = useState(false);
  const goalBusyRef = useRef(false);

  // Skills drawer & pinned skills
  const [skills, setSkills] = useState<AgentSkill[]>([]);
  const [pinnedSkillIds, setPinnedSkillIds] = useState<string[]>(readPinnedSkills);
  const [skillsOpen, setSkillsOpen] = useState(false);
  const [sceneBackupsOpen, setSceneBackupsOpen] = useState(false);

  // Quota & usage
  const [quota, setQuota] = useState<AgentQuotaResponse | null>(null);
  const [quotaLoading, setQuotaLoading] = useState(false);
  const [quotaOpen, setQuotaOpen] = useState(false);

  // Composer, attachments & lightbox
  const [input, setInput] = useState("");
  const [pendingAttachments, setPendingAttachments] = useState<AgentAttachment[]>([]);
  const [lightboxUrl, setLightboxUrl] = useState<string | null>(null);
  const [errorMsg, setErrorMsg] = useState("");

  const textareaRef = useRef<HTMLTextAreaElement | null>(null);
  const loadGenRef = useRef(0);
  const activeThreadIdRef = useRef<number | null>(activeThreadId);
  activeThreadIdRef.current = activeThreadId;

  const activeThread = useMemo(
    () => threads.find((th) => th.id === activeThreadId) ?? null,
    [threads, activeThreadId],
  );
  const modelCaps = useMemo(
    () => getModelCapabilities(providerId, modelName),
    [providerId, modelName],
  );

  const refreshQuota = useCallback(
    async (tid: number | null, refreshBalance: boolean) => {
      setQuotaLoading(true);
      try {
        const q = await getAgentQuota({ threadId: tid, refreshBalance });
        setQuota(q);
      } catch {
        /* non-blocking */
      } finally {
        setQuotaLoading(false);
      }
    },
    [],
  );

  const {
    sending,
    compacting,
    optimisticUser,
    liveThinking,
    liveContent,
    liveSteps,
    pendingApproval,
    pendingAskUser,
    interactionBusy,
    lastPrunedTokens,
    liveBreakdown,
    queuedFollowups,
    pendingSteers,
    runInputMode,
    setRunInputMode,
    messagesBoxRef,
    showScrollDown,
    lastAssistantMsgId,
    jumpToBottom,
    handleMessagesScroll,
    handleMessagesWheel,
    abortAndResetStream,
    attachActiveRun,
    removeQueuedFollowup,
    stopStreaming,
    handleCompactThread,
    sendMessage,
    regenerateLastReply,
    submitApproval,
    submitAskUser,
  } = useAgentStream({
    projectPath,
    projectName,
    selectedItemId,
    activeAvatarName,
    activeThreadId,
    setActiveThreadId,
    messages,
    setMessages,
    setThreads,
    pinnedSkillIds,
    pendingAttachments,
    setPendingAttachments,
    setInput,
    setErrorMsg,
    setCtxWarnDismissed,
    supportsLiveBalance: modelCaps.supportsLiveBalance,
    contextWindow: modelCaps.contextWindow,
    refreshQuota,
    onToast,
  });

  const loadAgentSettings = useCallback(() => {
    void getSettings()
      .then((s) => {
        setSavedProviders(s.aiProviders ?? {});
        setAutoSnapshot(s.agentAutoSnapshot ?? true);
        const ci = s.agentCustomInstructions ?? "";
        setCustomInstructions(ci);
        setCustomInstructionsDraft(ci);
      })
      .catch(() => { /* ignore */ });
  }, []);

  useEffect(() => {
    loadAgentSettings();
  }, [loadAgentSettings]);

  // Close popovers on outside click or Escape
  useEffect(() => {
    if (!modelMenuOpen && !prefsOpen) return;
    const onDown = (e: MouseEvent) => {
      const target = e.target as Node | null;
      if (modelMenuOpen && modelMenuRef.current && target && !modelMenuRef.current.contains(target)) {
        setModelMenuOpen(false);
      }
      if (prefsOpen && prefsMenuRef.current && target && !prefsMenuRef.current.contains(target)) {
        setPrefsOpen(false);
      }
    };
    const onKey = (e: globalThis.KeyboardEvent) => {
      if (e.key === "Escape") {
        setModelMenuOpen(false);
        setPrefsOpen(false);
      }
    };
    document.addEventListener("mousedown", onDown);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("mousedown", onDown);
      document.removeEventListener("keydown", onKey);
    };
  }, [modelMenuOpen, prefsOpen]);

  // Close lightbox on Escape
  useEffect(() => {
    if (!lightboxUrl) return;
    const onKey = (e: globalThis.KeyboardEvent) => {
      if (e.key === "Escape") {
        setLightboxUrl(null);
      }
    };
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("keydown", onKey);
    };
  }, [lightboxUrl]);

  // Load skills catalog on mount
  useEffect(() => {
    let alive = true;
    void listAgentSkills()
      .then((res) => {
        if (alive) setSkills(res.skills ?? []);
      })
      .catch(() => { /* ignore */ });
    return () => {
      alive = false;
    };
  }, []);

  // Consume dragged item from ModdingWorkspace left pane
  useEffect(() => {
    if (!pendingAttachItem) return;
    setPendingAttachments((prev) => {
      if (prev.some((a) => a.kind === "item" && a.itemId === pendingAttachItem.id)) {
        return prev;
      }
      if (prev.length >= 6) {
        onToast("info", twRef.current("ag.maxAttachments"));
        return prev;
      }
      return [
        ...prev,
        {
          kind: "item",
          itemId: pendingAttachItem.id,
          title: pendingAttachItem.title,
          titleZh: pendingAttachItem.titleZh ?? null,
          coverUrl: pendingAttachItem.coverUrl ?? null,
        },
      ];
    });
    onClearPendingAttachItem?.();
    requestAnimationFrame(() => textareaRef.current?.focus());
  }, [pendingAttachItem, onClearPendingAttachItem, onToast]);

  const skillsRef = useRef(skills);
  skillsRef.current = skills;
  const lastConsumedPromptSeqRef = useRef<number | null>(null);

  // Consume structured fix prompt handed off from AvatarHealthPanel
  useEffect(() => {
    if (!pendingPrompt) return;
    if (lastConsumedPromptSeqRef.current === pendingPrompt.seq) return;
    lastConsumedPromptSeqRef.current = pendingPrompt.seq;
    const incoming = pendingPrompt.prompt.trim();
    if (incoming) {
      setInput((prev) => {
        const cur = prev.trim();
        return cur ? `${cur}\n\n${incoming}` : incoming;
      });
    }
    if (pendingPrompt.skillIds && pendingPrompt.skillIds.length > 0) {
      const currentSkills = skillsRef.current;
      const knownIds = currentSkills.length > 0 ? new Set(currentSkills.map((s) => s.id)) : null;
      const toAdd = pendingPrompt.skillIds.filter((id) => !knownIds || knownIds.has(id));
      if (toAdd.length > 0) {
        setPinnedSkillIds((prev) => {
          const next = Array.from(new Set([...prev, ...toAdd]));
          if (next.length !== prev.length) savePinnedSkills(next);
          return next;
        });
      }
    }
    onClearPendingPrompt?.();
    onToast("info", twRef.current("ag.healthHandoffToast"));
    requestAnimationFrame(() => textareaRef.current?.focus());
  }, [pendingPrompt, onClearPendingPrompt, onToast]);

  useEffect(() => {
    setConfirmDelete(false);
    setEditingTitle(false);
    setCtxWarnDismissed(false);
  }, [activeThreadId, projectKey]);

  const loadThreadMessages = useCallback(
    async (threadId: number, gen: number) => {
      setLoadingMessages(true);
      setErrorMsg("");
      try {
        const res = await getAgentMessages(threadId);
        if (loadGenRef.current !== gen) return;
        setMessages(res.messages ?? []);
        if (res.thread) {
          setThreads((prev) => prev.map((th) => (th.id === res.thread.id ? res.thread : th)));
        }
        jumpToBottom();
        void attachActiveRun(threadId);
      } catch (e) {
        if (loadGenRef.current !== gen) return;
        setErrorMsg(tw("ag.loadMsgErr", { err: describeError(e) }));
        setMessages([]);
      } finally {
        if (loadGenRef.current === gen) {
          setLoadingMessages(false);
        }
      }
    },
    [jumpToBottom, attachActiveRun, tw],
  );

  const loadThreadMessagesRef = useRef(loadThreadMessages);
  loadThreadMessagesRef.current = loadThreadMessages;
  const refreshQuotaRef = useRef(refreshQuota);
  refreshQuotaRef.current = refreshQuota;
  const abortAndResetStreamRef = useRef(abortAndResetStream);
  abortAndResetStreamRef.current = abortAndResetStream;

  // Automatically switch thread history whenever projectPath changes
  useEffect(() => {
    abortAndResetStreamRef.current();

    const gen = ++loadGenRef.current;
    setLoadingThreads(true);
    setErrorMsg("");
    setMessages([]);
    setActiveThreadId(null);
    setConfirmDelete(false);
    setEditingTitle(false);

    void listAgentThreads(projectPath || undefined, projectName || undefined)
      .then(async (res) => {
        if (loadGenRef.current !== gen) return;
        const list = res.threads ?? [];
        setThreads(list);
        setConfigReady(res.configReady);
        setProviderId(res.provider ?? "");
        setModelName(res.model ?? "");
        setUnityWritePolicy(res.unityWritePolicy ?? (res.allowUnityWrite ? "approve" : "readonly"));
        if (list.length > 0) {
          const latest = list[0]!;
          setActiveThreadId(latest.id);
          await loadThreadMessagesRef.current(latest.id, gen);
          void refreshQuotaRef.current(latest.id, true);
        } else {
          setActiveThreadId(null);
          setMessages([]);
          void refreshQuotaRef.current(null, true);
        }
      })
      .catch((e) => {
        if (loadGenRef.current !== gen) return;
        setThreads([]);
        setErrorMsg(twRef.current("ag.loadThreadsErr", { err: describeError(e) }));
      })
      .finally(() => {
        if (loadGenRef.current === gen) {
          setLoadingThreads(false);
        }
      });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [projectKey, projectPath, projectName]);

  // Refresh active provider/model/configReady + balance when settings drawer updates
  useEffect(() => {
    if (!configRefreshKey) return;
    let alive = true;
    loadAgentSettings();
    void listAgentThreads(projectPath || undefined, projectName || undefined)
      .then((res) => {
        if (!alive) return;
        setConfigReady(res.configReady);
        setProviderId(res.provider ?? "");
        setModelName(res.model ?? "");
        setUnityWritePolicy(res.unityWritePolicy ?? (res.allowUnityWrite ? "approve" : "readonly"));
        void refreshQuota(activeThreadIdRef.current, true);
      })
      .catch(() => { /* ignore */ });
    return () => {
      alive = false;
    };
  }, [configRefreshKey, projectPath, projectName, refreshQuota, loadAgentSettings]);

  const handleSelectThread = async (threadId: number) => {
    abortAndResetStream();
    setActiveThreadId(threadId);
    const gen = ++loadGenRef.current;
    await loadThreadMessages(threadId, gen);
    void refreshQuota(threadId, false);
  };

  const handleToggleGoalPause = async () => {
    if (!activeThread || !activeThread.goal || goalBusy || goalBusyRef.current) return;
    const reqThreadId = activeThread.id;
    const currentGoal = activeThread.goal;
    const nextPhase = currentGoal.phase === "active" ? "paused" : "active";
    const expectedRevision = activeThread.goalRevision;
    goalBusyRef.current = true;
    setGoalBusy(true);
    try {
      const res = await updateAgentGoal(
        reqThreadId,
        {
          ...currentGoal,
          phase: nextPhase,
        },
        expectedRevision,
      );
      setThreads((prev) =>
        prev.map((th) => (
          th.id === res.thread.id
            ? { ...res.thread, goal: res.goal, goalRevision: res.goalRevision ?? res.thread.goalRevision }
            : th
        )),
      );
      onToast("info", tw(nextPhase === "paused" ? "ag.goalPausedToast" : "ag.goalResumedToast"));
    } catch (e) {
      if (e instanceof ApiError && e.status === 409) {
        if (activeThreadIdRef.current === reqThreadId) {
          const gen = ++loadGenRef.current;
          await loadThreadMessages(reqThreadId, gen);
          onToast("info", tw("ag.goalConflictRefreshed"));
        }
      } else {
        onToast("bad", tw("ag.goalUpdateErr", { err: describeError(e) }));
      }
    } finally {
      goalBusyRef.current = false;
      setGoalBusy(false);
    }
  };

  const handleClearGoal = async () => {
    if (!activeThread || !activeThread.goal || goalBusy || goalBusyRef.current) return;
    const reqThreadId = activeThread.id;
    const expectedRevision = activeThread.goalRevision;
    goalBusyRef.current = true;
    setGoalBusy(true);
    try {
      const res = await clearAgentGoal(reqThreadId, expectedRevision);
      setThreads((prev) =>
        prev.map((th) => (
          th.id === res.thread.id
            ? { ...res.thread, goal: null, goalRevision: res.goalRevision ?? res.thread.goalRevision }
            : th
        )),
      );
      onToast("info", tw("ag.goalClearedToast"));
    } catch (e) {
      if (e instanceof ApiError && e.status === 409) {
        if (activeThreadIdRef.current === reqThreadId) {
          const gen = ++loadGenRef.current;
          await loadThreadMessages(reqThreadId, gen);
          onToast("info", tw("ag.goalConflictRefreshed"));
        }
      } else {
        onToast("bad", tw("ag.goalUpdateErr", { err: describeError(e) }));
      }
    } finally {
      goalBusyRef.current = false;
      setGoalBusy(false);
    }
  };

  const handleNewThread = async () => {
    if (creatingThread || sending) return;
    abortAndResetStream();
    setCreatingThread(true);
    setErrorMsg("");
    try {
      const res = await createAgentThread({
        projectPath: projectPath || undefined,
        projectName: projectName || undefined,
      });
      const created = res.thread;
      setThreads((prev) => [created, ...prev.filter((th) => th.id !== created.id)]);
      setActiveThreadId(created.id);
      setMessages([]);
      setConfirmDelete(false);
      setEditingTitle(false);
      void refreshQuota(created.id, false);
    } catch (e) {
      onToast("bad", tw("ag.newThreadErr", { err: describeError(e) }));
    } finally {
      setCreatingThread(false);
    }
  };

  const beginRenameTitle = () => {
    if (!activeThread || sending) return;
    setTitleDraft(activeThread.title);
    setEditingTitle(true);
  };

  const commitRenameTitle = async () => {
    if (!activeThreadId || savingTitle) return;
    const trimmed = titleDraft.trim();
    if (!trimmed) {
      setEditingTitle(false);
      return;
    }
    setSavingTitle(true);
    try {
      const res = await renameAgentThread(activeThreadId, trimmed);
      setThreads((prev) => prev.map((th) => (th.id === res.thread.id ? res.thread : th)));
      setEditingTitle(false);
      onToast("ok", tw("ag.renamed"));
    } catch (e) {
      onToast("bad", tw("ag.renameErr", { err: describeError(e) }));
    } finally {
      setSavingTitle(false);
    }
  };

  const handleDeleteThread = async () => {
    if (!activeThreadId || deletingThread || sending) return;
    if (!confirmDelete) {
      setConfirmDelete(true);
      return;
    }
    setDeletingThread(true);
    const targetId = activeThreadId;
    try {
      await deleteAgentThread(targetId);
      abortAndResetStream();
      const nextList = threads.filter((th) => th.id !== targetId);
      setThreads(nextList);
      setConfirmDelete(false);
      onToast("ok", tw("ag.deleted"));
      if (nextList.length > 0) {
        const nextId = nextList[0]!.id;
        setActiveThreadId(nextId);
        const gen = ++loadGenRef.current;
        await loadThreadMessages(nextId, gen);
        void refreshQuota(nextId, false);
      } else {
        setActiveThreadId(null);
        setMessages([]);
        void refreshQuota(null, false);
      }
    } catch (e) {
      onToast("bad", tw("ag.deleteErr", { err: describeError(e) }));
    } finally {
      setDeletingThread(false);
    }
  };

  const handleChangeWritePolicy = async (next: UnityWritePolicy) => {
    if (savingWriteToggle || next === unityWritePolicy) return;
    setSavingWriteToggle(true);
    try {
      await updateSettings({ agentUnityWritePolicy: next });
      setUnityWritePolicy(next);
      const toastKey =
        next === "auto"
          ? "ag.policyAutoToast"
          : next === "approve"
            ? "ag.policyApproveToast"
            : "ag.policyReadonlyToast";
      onToast("info", tw(toastKey));
    } catch (e) {
      onToast("bad", tw("ag.writeToggleErr", { err: describeError(e) }));
    } finally {
      setSavingWriteToggle(false);
    }
  };

  const togglePinSkill = (id: string) => {
    setPinnedSkillIds((prev) => {
      const next = prev.includes(id) ? prev.filter((x) => x !== id) : [...prev, id];
      savePinnedSkills(next);
      return next;
    });
  };

  const pinSkills = (ids: string[]) => {
    if (ids.length === 0) return;
    const toAdd =
      skills.length > 0 ? ids.filter((id) => skills.some((s) => s.id === id)) : ids;
    if (toAdd.length === 0) return;
    setPinnedSkillIds((prev) => {
      const next = Array.from(new Set([...prev, ...toAdd]));
      if (next.length === prev.length) return prev;
      savePinnedSkills(next);
      return next;
    });
  };

  const handleSkillSaved = (skill: AgentSkill) => {
    setSkills((prev) => [...prev.filter((s) => s.id !== skill.id), skill]);
  };

  const handleSkillDeleted = (id: string) => {
    setSkills((prev) => prev.filter((s) => s.id !== id));
    setPinnedSkillIds((prev) => {
      const next = prev.filter((x) => x !== id);
      savePinnedSkills(next);
      return next;
    });
  };

  const handleQuickSwitchModel = async (pid: string, nextModel: string) => {
    if (sending || switchingModel) return;
    setSwitchingModel(true);
    try {
      await updateSettings({
        agentProvider: pid,
        aiProviderUpdates: { [pid]: { model: nextModel } },
      });
      setProviderId(pid);
      setModelName(nextModel);
      const prevProf = savedProviders[pid];
      const nextApiBase = prevProf?.apiBase ?? getAiProviderPreset(pid).defaultBase;
      const nextApiKeySet = prevProf?.apiKeySet ?? false;
      if (nextApiKeySet || (pid === "ollama" && Boolean(nextApiBase?.trim()))) {
        setConfigReady(true);
      }
      setSavedProviders((prev) => ({
        ...prev,
        [pid]: {
          apiBase: prev[pid]?.apiBase ?? getAiProviderPreset(pid).defaultBase,
          apiKeySet: prev[pid]?.apiKeySet ?? false,
          model: nextModel,
        },
      }));
      setModelMenuOpen(false);
      const nextCaps = getModelCapabilities(pid, nextModel);
      void refreshQuota(activeThreadId, nextCaps.supportsLiveBalance);
      const pName = localizeAiProvider(getAiProviderPreset(pid), locale).name;
      onToast("ok", `${pName} · ${nextModel}`);
    } catch (e) {
      onToast("bad", describeError(e));
    } finally {
      setSwitchingModel(false);
    }
  };

  const handleToggleAutoSnapshot = async (next: boolean) => {
    if (savingAutoSnapshot) return;
    setSavingAutoSnapshot(true);
    try {
      await updateSettings({ agentAutoSnapshot: next });
      setAutoSnapshot(next);
      onToast("ok", t("agent.prefsSaved"));
    } catch (e) {
      onToast("bad", describeError(e));
    } finally {
      setSavingAutoSnapshot(false);
    }
  };

  const handleSaveCustomInstructions = async () => {
    if (savingCustomInstructions) return;
    setSavingCustomInstructions(true);
    try {
      await updateSettings({ agentCustomInstructions: customInstructionsDraft });
      setCustomInstructions(customInstructionsDraft);
      onToast("ok", t("agent.prefsSaved"));
    } catch (e) {
      onToast("bad", describeError(e));
    } finally {
      setSavingCustomInstructions(false);
    }
  };

  const handleCopyCode = (code: string) => {
    void navigator.clipboard
      ?.writeText(code)
      .then(() => onToast("ok", tw("ag.codeCopied")))
      .catch(() => onToast("bad", tw("ag.copyErr")));
  };

  const handleCopyReply = (content: string) => {
    void navigator.clipboard
      ?.writeText(content)
      .then(() => onToast("ok", t("agent.replyCopied")))
      .catch(() => onToast("bad", tw("ag.copyErr")));
  };

  const quickPrompts = useMemo(() => {
    const inspectPrompt = selectedItemTitle
      ? tw("ag.promptInspectItem", { title: selectedItemTitle })
      : tw("ag.promptInspectUnity");
    const searchPrompt = activeAvatarName
      ? tw("ag.promptRecommendAvatar", { name: activeAvatarName })
      : tw("ag.promptRecommendGeneral");
    return [
      { label: t("agent.quickDiagnose"), prompt: tw("ag.promptDiagnose") },
      { label: t("agent.quickMa"), prompt: tw("ag.promptMA") },
      { label: t("agent.quickViewport"), prompt: tw("ag.promptViewport") },
      { label: t("agent.quickConsole"), prompt: tw("ag.promptConsole") },
      {
        label: selectedItemTitle ? `${t("agent.quickExplain")} · ${selectedItemTitle}` : t("agent.quickExplain"),
        prompt: inspectPrompt,
      },
      { label: t("agent.quickFindTools"), prompt: searchPrompt },
    ];
  }, [selectedItemTitle, activeAvatarName, t, tw]);

  // Split compacted vs active messages
  const compactedBeforeId = activeThread?.compactedBeforeId ?? 0;
  const compactedMsgs = useMemo(
    () => (compactedBeforeId > 0 ? messages.filter((m) => m.id <= compactedBeforeId) : []),
    [messages, compactedBeforeId],
  );
  const activeMsgs = useMemo(
    () => (compactedBeforeId > 0 ? messages.filter((m) => m.id > compactedBeforeId) : messages),
    [messages, compactedBeforeId],
  );

  // Context window occupancy calculation
  const usedCtxTokens = useMemo(() => {
    const tracked = activeThread?.lastPromptTokens ?? quota?.thread?.lastPromptTokens ?? 0;
    if (tracked > 0) return tracked;
    if (activeMsgs.length === 0 && !activeThread?.contextSummary) return 0;
    let est = 500;
    if (activeThread?.contextSummary) est += estimateTokens(activeThread.contextSummary);
    for (const m of activeMsgs) est += estimateTokens(m.content);
    return est;
  }, [activeThread, quota, activeMsgs]);

  const ctxPct = Math.min(100, Math.round((usedCtxTokens / Math.max(1, modelCaps.contextWindow)) * 100));
  const ctxTone: "ok" | "warn" | "bad" = ctxPct >= 85 ? "bad" : ctxPct >= 65 ? "warn" : "ok";
  const contextBreakdown = liveBreakdown ?? activeThread?.contextBreakdown ?? null;
  const canCompact = Boolean(activeThreadId) && activeMsgs.length >= 2 && !sending && !compacting;

  const pinnedSkills = useMemo(
    () => skills.filter((s) => pinnedSkillIds.includes(s.id)),
    [skills, pinnedSkillIds],
  );

  const contextParts: string[] = [];
  if (activeAvatarName) contextParts.push(tw("ag.ctxAvatar", { name: activeAvatarName }));
  if (selectedItemTitle) contextParts.push(tw("ag.ctxItem", { title: selectedItemTitle }));
  const isEmpty = !loadingThreads && !loadingMessages && messages.length === 0 && !optimisticUser;

  // Configured providers for quick switcher
  const configuredProviders = useMemo(() => {
    const entries: Array<[string, AiProviderSavedProfile]> = Object.entries(savedProviders).filter(
      ([id, prof]) => Boolean(prof.apiKeySet) || (id === "ollama" && Boolean(prof.apiBase?.trim())) || id === providerId,
    );
    if (providerId && !entries.some(([id]) => id === providerId)) {
      entries.unshift([providerId, { apiBase: "", model: modelName, apiKeySet: false }]);
    }
    return entries.map(([pid, prof]) => {
      const preset = getAiProviderPreset(pid);
      const localized = localizeAiProvider(preset, locale);
      const models = [...preset.models];
      const savedM = prof.model?.trim();
      if (savedM && !models.includes(savedM)) {
        models.unshift(savedM);
      }
      if (pid === providerId && modelName.trim() && !models.includes(modelName.trim())) {
        models.unshift(modelName.trim());
      }
      return { id: pid, name: localized.name, models };
    });
  }, [savedProviders, providerId, modelName, locale]);

  const providerLabel = providerId
    ? localizeAiProvider(getAiProviderPreset(providerId), locale).name
    : t("agent.noProvider");

  // Quota badge summary
  const balanceText = useMemo(() => {
    const b = quota?.balance;
    if (b?.supported && b.totalBalance) {
      return `💰 ${currencySymbol(b.currency)}${b.totalBalance}`;
    }
    const todayTot = (quota?.today.promptTokens ?? 0) + (quota?.today.completionTokens ?? 0);
    return `📊 ${t("agent.todayBadge")} ${formatTokenCount(todayTot)} tok`;
  }, [quota, t]);

  return (
    <div className="agent-panel">
      {/* Top toolbar */}
      <AgentHeader
        unityConnected={unityConnected}
        projectPath={projectPath}
        displayProject={displayProject}
        threads={threads}
        activeThreadId={activeThreadId}
        loadingThreads={loadingThreads}
        sending={sending}
        editingTitle={editingTitle}
        titleDraft={titleDraft}
        savingTitle={savingTitle}
        onChangeTitleDraft={setTitleDraft}
        onBeginRenameTitle={beginRenameTitle}
        onCommitRenameTitle={() => void commitRenameTitle()}
        onCancelRenameTitle={() => setEditingTitle(false)}
        creatingThread={creatingThread}
        onNewThread={() => void handleNewThread()}
        confirmDelete={confirmDelete}
        deletingThread={deletingThread}
        onDeleteThread={() => void handleDeleteThread()}
        onCancelDeleteThread={() => setConfirmDelete(false)}
        onSelectThread={(id) => void handleSelectThread(id)}
        unityWritePolicy={unityWritePolicy}
        savingWriteToggle={savingWriteToggle}
        onChangeWritePolicy={(next) => void handleChangeWritePolicy(next)}
        skillsCount={skills.length}
        pinnedSkillCount={pinnedSkillIds.length}
        skillsOpen={skillsOpen}
        onToggleSkillsOpen={() => {
          const next = !skillsOpen;
          setSkillsOpen(next);
          if (next) {
            setSceneBackupsOpen(false);
            setPrefsOpen(false);
            setModelMenuOpen(false);
            setQuotaOpen(false);
          }
        }}
        sceneBackupsOpen={sceneBackupsOpen}
        onToggleSceneBackupsOpen={() => {
          const next = !sceneBackupsOpen;
          setSceneBackupsOpen(next);
          if (next) {
            setSkillsOpen(false);
            setPrefsOpen(false);
            setModelMenuOpen(false);
            setQuotaOpen(false);
          }
        }}
        prefsOpen={prefsOpen}
        prefsMenuRef={prefsMenuRef}
        autoSnapshot={autoSnapshot}
        savingAutoSnapshot={savingAutoSnapshot}
        customInstructions={customInstructions}
        customInstructionsDraft={customInstructionsDraft}
        savingCustomInstructions={savingCustomInstructions}
        onTogglePrefsOpen={() => {
          const next = !prefsOpen;
          setPrefsOpen(next);
          if (next) {
            setSkillsOpen(false);
            setModelMenuOpen(false);
            setQuotaOpen(false);
            setCustomInstructionsDraft(customInstructions);
          }
        }}
        onClosePrefs={() => setPrefsOpen(false)}
        onToggleAutoSnapshot={(next) => void handleToggleAutoSnapshot(next)}
        onChangeCustomInstructionsDraft={setCustomInstructionsDraft}
        onSaveCustomInstructions={() => void handleSaveCustomInstructions()}
        modelMenuOpen={modelMenuOpen}
        modelMenuRef={modelMenuRef}
        switchingModel={switchingModel}
        supportsVision={modelCaps.supportsVision}
        providerId={providerId}
        providerLabel={providerLabel}
        modelName={modelName}
        configuredProviders={configuredProviders}
        onToggleModelMenuOpen={() => {
          const next = !modelMenuOpen;
          setModelMenuOpen(next);
          if (next) {
            setSkillsOpen(false);
            setPrefsOpen(false);
            setQuotaOpen(false);
          }
        }}
        onQuickSwitchModel={(pid, m) => void handleQuickSwitchModel(pid, m)}
        onOpenAiSettings={onOpenAiSettings}
        onCloseModelMenu={() => setModelMenuOpen(false)}
      />

      {/* Skills drawer */}
      {skillsOpen && (
        <AgentSkillsDrawer
          skills={skills}
          pinnedSkillIds={pinnedSkillIds}
          onTogglePinSkill={togglePinSkill}
          onSkillSaved={handleSkillSaved}
          onSkillDeleted={handleSkillDeleted}
          onClose={() => setSkillsOpen(false)}
          onToast={onToast}
        />
      )}

      {/* Scene backups drawer */}
      {sceneBackupsOpen && (
        <AgentSceneBackupsDrawer
          projectPath={projectPath}
          unityConnected={unityConnected}
          onClose={() => setSceneBackupsOpen(false)}
          onToast={onToast}
        />
      )}

      {/* Sticky collapsible goal bar */}
      {activeThread?.goal && (
        <AgentGoalBar
          key={activeThreadId ?? "none"}
          goal={activeThread.goal}
          busy={goalBusy}
          onTogglePause={() => void handleToggleGoalPause()}
          onClearGoal={() => void handleClearGoal()}
        />
      )}

      {/* Message list container */}
      <AgentMessageList
        messagesBoxRef={messagesBoxRef}
        onScroll={handleMessagesScroll}
        onWheel={handleMessagesWheel}
        showScrollDown={showScrollDown}
        onJumpToBottom={jumpToBottom}
        configReady={configReady}
        loadingThreads={loadingThreads}
        loadingMessages={loadingMessages}
        isEmpty={isEmpty}
        unityConnected={unityConnected}
        projectPath={projectPath}
        displayProject={displayProject}
        skillsCount={skills.length}
        quickPrompts={quickPrompts}
        sending={sending}
        activeThread={activeThread}
        activeThreadId={activeThreadId}
        compactedMsgs={compactedMsgs}
        activeMsgs={activeMsgs}
        compactedBeforeId={compactedBeforeId}
        contextSummary={activeThread?.contextSummary}
        lastAssistantMsgId={lastAssistantMsgId}
        optimisticUser={optimisticUser}
        liveThinking={liveThinking}
        liveContent={liveContent}
        liveSteps={liveSteps}
        pendingApproval={pendingApproval}
        pendingAskUser={pendingAskUser}
        interactionBusy={interactionBusy}
        lastPrunedTokens={lastPrunedTokens}
        errorMsg={errorMsg}
        onOpenAiSettings={onOpenAiSettings}
        onOpenInspectItem={onOpenInspectItem}
        onSendMessage={(prompt) => void sendMessage(prompt)}
        onCopyCode={handleCopyCode}
        onCopyReply={handleCopyReply}
        onRegenerate={() => void regenerateLastReply()}
        onPreviewImage={(url) => setLightboxUrl(url)}
        onSubmitApproval={(decision, reason) => void submitApproval(decision, reason)}
        onSubmitAskUser={(selectedIds, customText) => void submitAskUser(selectedIds, customText)}
        onRollbackNoteRecorded={(msg, thread) => {
          if (activeThreadIdRef.current === msg.threadId) {
            setMessages((prev) => (prev.some((x) => x.id === msg.id) ? prev : [...prev, msg]));
          }
          if (thread) {
            setThreads((prev) => prev.map((th) => (th.id === thread.id ? thread : th)));
          }
        }}
        onToast={onToast}
      />

      {/* Quick prompts, status bar, quota card & composer */}
      <AgentComposer
        isEmpty={isEmpty}
        quickPrompts={quickPrompts}
        sending={sending}
        onSendMessage={(text, extraSkillIds) => void sendMessage(text, undefined, extraSkillIds)}
        onStopStreaming={stopStreaming}
        usedCtxTokens={usedCtxTokens}
        ctxPct={ctxPct}
        ctxTone={ctxTone}
        contextBreakdown={contextBreakdown}
        lastPrunedTokens={lastPrunedTokens}
        modelCaps={modelCaps}
        modelName={modelName}
        configReady={configReady}
        selectedItemId={selectedItemId}
        activeAvatarName={activeAvatarName}
        projectPath={projectPath}
        projectName={projectName}
        canCompact={canCompact}
        compacting={compacting}
        onCompact={(compactAll) => void handleCompactThread(compactAll)}
        quotaOpen={quotaOpen}
        onToggleQuotaOpen={() => {
          const next = !quotaOpen;
          setQuotaOpen(next);
          if (next) {
            setSkillsOpen(false);
            setPrefsOpen(false);
            setModelMenuOpen(false);
            void refreshQuota(activeThreadId, true);
          }
        }}
        quotaLoading={quotaLoading}
        quota={quota}
        balanceText={balanceText}
        activeThread={activeThread}
        activeThreadId={activeThreadId}
        hasMessages={messages.length > 0}
        onRefreshQuota={(tid, refreshBalance) => void refreshQuota(tid, refreshBalance)}
        onCloseQuota={() => setQuotaOpen(false)}
        ctxWarnDismissed={ctxWarnDismissed}
        onDismissCtxWarn={() => setCtxWarnDismissed(true)}
        contextParts={contextParts}
        skills={skills}
        pinnedSkills={pinnedSkills}
        onTogglePinSkill={togglePinSkill}
        onPinSkills={pinSkills}
        pendingAttachments={pendingAttachments}
        setPendingAttachments={setPendingAttachments}
        queuedFollowups={queuedFollowups}
        pendingSteers={pendingSteers}
        runInputMode={runInputMode}
        onChangeRunInputMode={setRunInputMode}
        onRemoveQueued={(id) => void removeQueuedFollowup(id)}
        input={input}
        setInput={setInput}
        textareaRef={textareaRef}
        onOpenAiSettings={onOpenAiSettings}
        onToast={onToast}
      />

      {/* Image lightbox preview */}
      {lightboxUrl && (
        <div
          className="agent-lightbox"
          role="dialog"
          aria-modal="true"
          onClick={() => setLightboxUrl(null)}
        >
          <img src={lightboxUrl} alt={tw("ag.lightboxAlt")} onClick={(e) => e.stopPropagation()} />
          <button
            type="button"
            className="btn agent-lightbox-close"
            onClick={() => setLightboxUrl(null)}
          >
            {t("common.close")}
          </button>
        </div>
      )}
    </div>
  );
}
