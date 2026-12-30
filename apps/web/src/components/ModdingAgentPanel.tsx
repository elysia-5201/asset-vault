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
  deleteAgentSkill,
  deleteAgentThread,
  describeError,
  getAgentMessages,
  getAgentQuota,
  getSettings,
  listAgentSkills,
  listAgentThreads,
  renameAgentThread,
  saveAgentSkill,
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

  // Thread rename & delete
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
  const [previewSkillId, setPreviewSkillId] = useState<string | null>(null);
  const [addingSkill, setAddingSkill] = useState(false);
  const [newSkillId, setNewSkillId] = useState("");
  const [newSkillName, setNewSkillName] = useState("");
  const [newSkillSummary, setNewSkillSummary] = useState("");
  const [newSkillContent, setNewSkillContent] = useState("");
  const [savingSkill, setSavingSkill] = useState(false);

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
    () => threads.find((t) => t.id === activeThreadId) ?? null,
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
          setThreads((prev) => prev.map((t) => (t.id === res.thread.id ? res.thread : t)));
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
        prev.map((t) => (
          t.id === res.thread.id
            ? { ...res.thread, goal: res.goal, goalRevision: res.goalRevision ?? res.thread.goalRevision }
            : t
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
        prev.map((t) => (
          t.id === res.thread.id
            ? { ...res.thread, goal: null, goalRevision: res.goalRevision ?? res.thread.goalRevision }
            : t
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
      setThreads((prev) => [created, ...prev.filter((t) => t.id !== created.id)]);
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
      setThreads((prev) => prev.map((t) => (t.id === res.thread.id ? res.thread : t)));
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
      const nextList = threads.filter((t) => t.id !== targetId);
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
    const validIds =
      skills.length > 0 ? ids.filter((id) => skills.some((s) => s.id === id)) : ids;
    const toAdd = validIds.length > 0 ? validIds : ids;
    setPinnedSkillIds((prev) => {
      const next = Array.from(new Set([...prev, ...toAdd]));
      if (next.length === prev.length) return prev;
      savePinnedSkills(next);
      return next;
    });
  };

  const handleCreateCustomSkill = async () => {
    if (savingSkill) return;
    if (!newSkillId.trim() || !newSkillName.trim() || !newSkillContent.trim()) {
      onToast("bad", tw("ag.skillFieldsRequired"));
      return;
    }
    setSavingSkill(true);
    try {
      const res = await saveAgentSkill({
        id: newSkillId.trim(),
        name: newSkillName.trim(),
        category: tw("ag.skillCategoryCustom"),
        summary: newSkillSummary.trim(),
        content: newSkillContent.trim(),
      });
      setSkills((prev) => [...prev.filter((s) => s.id !== res.skill.id), res.skill]);
      setAddingSkill(false);
      setNewSkillId("");
      setNewSkillName("");
      setNewSkillSummary("");
      setNewSkillContent("");
      onToast("ok", tw("ag.skillSaved", { name: res.skill.name }));
    } catch (e) {
      onToast("bad", tw("ag.skillSaveErr", { err: describeError(e) }));
    } finally {
      setSavingSkill(false);
    }
  };

  const handleDeleteCustomSkill = async (id: string) => {
    try {
      await deleteAgentSkill(id);
      setSkills((prev) => prev.filter((s) => s.id !== id));
      setPinnedSkillIds((prev) => {
        const next = prev.filter((x) => x !== id);
        savePinnedSkills(next);
        return next;
      });
      if (previewSkillId === id) setPreviewSkillId(null);
      onToast("ok", tw("ag.skillDeleted"));
    } catch (e) {
      onToast("bad", tw("ag.skillDeleteErr", { err: describeError(e) }));
    }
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
      {
        label: t("agent.quickDiagnose"),
        prompt: tw("ag.promptDiagnose"),
      },
      {
        label: t("agent.quickMa"),
        prompt: tw("ag.promptMA"),
      },
      {
        label: t("agent.quickViewport"),
        prompt: tw("ag.promptViewport"),
      },
      {
        label: t("agent.quickConsole"),
        prompt: tw("ag.promptConsole"),
      },
      {
        label: selectedItemTitle ? `${t("agent.quickExplain")} · ${selectedItemTitle}` : t("agent.quickExplain"),
        prompt: inspectPrompt,
      },
      {
        label: t("agent.quickFindTools"),
        prompt: searchPrompt,
      },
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
  const previewSkill = useMemo(
    () => skills.find((s) => s.id === previewSkillId) ?? null,
    [skills, previewSkillId],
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
      return {
        id: pid,
        name: localized.name,
        models,
      };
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
      <div className="agent-header">
        <div className="agent-header-row">
          <span
            className={"agent-project-badge" + (unityConnected ? " connected" : "")}
            title={projectPath || t("agent.noProject")}
          >
            📁 {unityConnected ? t("agent.projectTag", { name: displayProject }) : t("agent.noProject")}
          </span>

          {editingTitle ? (
            <div className="agent-title-edit-wrap">
              <input
                className="agent-title-input"
                type="text"
                autoFocus
                maxLength={40}
                value={titleDraft}
                disabled={savingTitle}
                onChange={(e) => setTitleDraft(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === "Enter") {
                    e.preventDefault();
                    void commitRenameTitle();
                  } else if (e.key === "Escape") {
                    setEditingTitle(false);
                  }
                }}
              />
              <button
                type="button"
                className="btn tiny primary"
                disabled={savingTitle || !titleDraft.trim()}
                onClick={() => void commitRenameTitle()}
                title={tw("ag.saveTitle")}
              >
                ✓
              </button>
              <button
                type="button"
                className="btn tiny ghost"
                disabled={savingTitle}
                onClick={() => setEditingTitle(false)}
                title={tw("ag.cancel")}
              >
                ✕
              </button>
            </div>
          ) : (
            <>
              <select
                className="agent-thread-select"
                aria-label={tw("ag.selectThreadAria")}
                disabled={loadingThreads || threads.length === 0}
                value={activeThreadId ?? ""}
                onChange={(e) => {
                  const id = Number(e.target.value);
                  if (Number.isFinite(id) && id > 0) void handleSelectThread(id);
                }}
              >
                {threads.length === 0 ? (
                  <option value="">{t("agent.noThreads")}</option>
                ) : (
                  threads.map((t) => (
                    <option key={t.id} value={t.id}>
                      {t.title}{typeof t.messageCount === "number" ? ` (${t.messageCount})` : ""}
                    </option>
                  ))
                )}
              </select>
              {activeThreadId !== null && (
                <button
                  type="button"
                  className="btn tiny ghost"
                  disabled={sending}
                  onClick={beginRenameTitle}
                  title={t("agent.renameThread")}
                >
                  ✎
                </button>
              )}
            </>
          )}

          <button
            type="button"
            className="btn tiny"
            disabled={creatingThread || sending}
            onClick={() => void handleNewThread()}
            title={t("agent.newThread")}
          >
            {creatingThread ? t("common.loading") : t("agent.newThread")}
          </button>
          {activeThreadId !== null && (
            confirmDelete ? (
              <>
                <button
                  type="button"
                  className="btn tiny danger"
                  disabled={deletingThread || sending}
                  onClick={() => void handleDeleteThread()}
                >
                  {deletingThread ? t("common.loading") : t("common.confirm")}
                </button>
                <button
                  type="button"
                  className="btn tiny ghost"
                  disabled={deletingThread}
                  onClick={() => setConfirmDelete(false)}
                >
                  {t("common.cancel")}
                </button>
              </>
            ) : (
              <button
                type="button"
                className="btn tiny ghost"
                disabled={sending}
                onClick={() => void handleDeleteThread()}
                title={t("agent.deleteThread")}
              >
                {t("agent.deleteThread")}
              </button>
            )
          )}
        </div>

        <div className="agent-header-row">
          <div className="agent-policy-seg" role="group" aria-label={t("settings.aiWritePolicy")}>
            {(
              [
                ["readonly", t("agent.policyReadonly"), t("agent.policyReadonlyTip")],
                ["approve", t("agent.policyApprove"), t("agent.policyApproveTip")],
                ["auto", t("agent.policyAuto"), t("agent.policyAutoTip")],
              ] as const
            ).map(([val, label, tip]) => (
              <button
                key={val}
                type="button"
                className={`agent-policy-btn tone-${val}${unityWritePolicy === val ? " active" : ""}`}
                disabled={savingWriteToggle}
                aria-pressed={unityWritePolicy === val}
                title={tip}
                onClick={() => void handleChangeWritePolicy(val)}
              >
                {label}
              </button>
            ))}
          </div>

          <button
            type="button"
            className={"btn tiny" + (skillsOpen || pinnedSkillIds.length > 0 ? " primary" : " ghost")}
            onClick={() => {
              const next = !skillsOpen;
              setSkillsOpen(next);
              if (next) {
                setPrefsOpen(false);
                setModelMenuOpen(false);
                setQuotaOpen(false);
              }
            }}
            title={t("agent.skills")}
          >
            📚 {t("agent.skills")}{pinnedSkillIds.length > 0 ? ` (${pinnedSkillIds.length})` : ` · ${skills.length}`}
          </button>

          <div className="agent-prefs-wrap" ref={prefsMenuRef}>
            <button
              type="button"
              className={"btn tiny" + (prefsOpen ? " primary" : " ghost")}
              onClick={() => {
                const next = !prefsOpen;
                setPrefsOpen(next);
                if (next) {
                  setSkillsOpen(false);
                  setModelMenuOpen(false);
                  setQuotaOpen(false);
                  setCustomInstructionsDraft(customInstructions);
                }
              }}
              title={t("agent.prefsTitle")}
            >
              ⚙ {t("agent.prefsBtn")}
              {customInstructions.trim().length > 0 && (
                <span className="agent-prefs-dot" aria-hidden="true" />
              )}
            </button>
            {prefsOpen && (
              <div className="agent-prefs-popover" role="dialog">
                <div className="agent-prefs-head">
                  <b>{t("agent.prefsTitle")}</b>
                  <button
                    type="button"
                    className="btn tiny ghost"
                    onClick={() => setPrefsOpen(false)}
                    aria-label={t("common.close")}
                  >
                    ×
                  </button>
                </div>
                <label className="agent-prefs-check">
                  <input
                    type="checkbox"
                    checked={autoSnapshot}
                    disabled={savingAutoSnapshot}
                    onChange={(e) => void handleToggleAutoSnapshot(e.target.checked)}
                  />
                  <span>{t("agent.autoSnapshotLabel")}</span>
                </label>
                <div className="agent-prefs-field">
                  <label htmlFor="agent-custom-instructions-input">
                    {t("settings.aiCustomInstructions")}
                  </label>
                  <textarea
                    id="agent-custom-instructions-input"
                    rows={4}
                    value={customInstructionsDraft}
                    disabled={savingCustomInstructions}
                    placeholder={t("settings.aiCustomInstructionsPlaceholder")}
                    onChange={(e) => setCustomInstructionsDraft(e.target.value)}
                  />
                </div>
                <div className="agent-prefs-actions">
                  <button
                    type="button"
                    className="btn tiny primary"
                    disabled={savingCustomInstructions}
                    onClick={() => void handleSaveCustomInstructions()}
                  >
                    {t("agent.prefsSave")}
                  </button>
                </div>
              </div>
            )}
          </div>

          <span className="spacer" />

          <div className="agent-model-menu-wrap" ref={modelMenuRef}>
            <button
              type="button"
              className={"agent-model-pill agent-model-pill-btn" + (modelMenuOpen ? " open" : "")}
              disabled={switchingModel}
              onClick={() => {
                const next = !modelMenuOpen;
                setModelMenuOpen(next);
                if (next) {
                  setSkillsOpen(false);
                  setPrefsOpen(false);
                  setQuotaOpen(false);
                }
              }}
              title={t("agent.switchModelTip")}
            >
              {modelCaps.supportsVision === true ? "👁 " : ""}
              {providerLabel} · {modelName || "..."} ▾
            </button>
            {modelMenuOpen && (
              <div className="agent-model-menu" role="menu">
                {configuredProviders.length === 0 ? (
                  <div className="agent-model-menu-empty">{t("agent.noOtherProviders")}</div>
                ) : (
                  configuredProviders.map((prov) => (
                    <div key={prov.id} className="agent-model-menu-group">
                      <div className="agent-model-menu-provider">{prov.name}</div>
                      <div className="agent-model-menu-models">
                        {prov.models.map((m) => {
                          const isActive = prov.id === providerId && m === modelName;
                          return (
                            <button
                              key={`${prov.id}:${m}`}
                              type="button"
                              className={"agent-model-option" + (isActive ? " active" : "")}
                              disabled={switchingModel}
                              onClick={() => void handleQuickSwitchModel(prov.id, m)}
                            >
                              {m}
                            </button>
                          );
                        })}
                      </div>
                    </div>
                  ))
                )}
                <div className="agent-model-menu-footer">
                  <button
                    type="button"
                    className="btn tiny ghost"
                    onClick={() => {
                      setModelMenuOpen(false);
                      onOpenAiSettings?.();
                    }}
                  >
                    {t("agent.openFullSettings")}
                  </button>
                </div>
              </div>
            )}
          </div>
        </div>
      </div>

      {/* Skills drawer */}
      {skillsOpen && (
        <div className="agent-skills-drawer">
          <div className="agent-skills-head">
            <div>
              <b>{t("agent.skillsTitle")}</b>
              <span className="hint" style={{ marginLeft: "6px" }}>
                {t("agent.skillsHint")}
              </span>
            </div>
            <div className="row" style={{ gap: "6px" }}>
              <button
                type="button"
                className="btn tiny"
                onClick={() => setAddingSkill((v) => !v)}
              >
                {addingSkill ? t("agent.cancelNewSkill") : t("agent.addCustomSkill")}
              </button>
              <button type="button" className="btn tiny ghost" onClick={() => setSkillsOpen(false)}>
                {t("modding.collapse")}
              </button>
            </div>
          </div>

          {addingSkill && (
            <div className="agent-skill-form">
              <div className="agent-skill-form-row">
                <input
                  type="text"
                  placeholder={tw("ag.skillIdPlaceholder")}
                  value={newSkillId}
                  onChange={(e) => setNewSkillId(e.target.value)}
                />
                <input
                  type="text"
                  placeholder={tw("ag.skillNamePlaceholder")}
                  value={newSkillName}
                  onChange={(e) => setNewSkillName(e.target.value)}
                />
              </div>
              <input
                type="text"
                placeholder={tw("ag.skillSummaryPlaceholder")}
                value={newSkillSummary}
                onChange={(e) => setNewSkillSummary(e.target.value)}
              />
              <textarea
                rows={4}
                placeholder={tw("ag.skillContentPlaceholder")}
                value={newSkillContent}
                onChange={(e) => setNewSkillContent(e.target.value)}
              />
              <div className="row" style={{ justifyContent: "flex-end", gap: "6px" }}>
                <button
                  type="button"
                  className="btn tiny primary"
                  disabled={savingSkill}
                  onClick={() => void handleCreateCustomSkill()}
                >
                  {savingSkill ? tw("ag.savingSkill") : tw("ag.saveSkill")}
                </button>
              </div>
            </div>
          )}

          <div className="agent-skills-list">
            {skills.map((sk) => {
              const pinned = pinnedSkillIds.includes(sk.id);
              const isPrev = previewSkillId === sk.id;
              return (
                <div key={sk.id} className={"agent-skill-card" + (pinned ? " pinned" : "")}>
                  <label className="agent-skill-check">
                    <input
                      type="checkbox"
                      checked={pinned}
                      onChange={() => togglePinSkill(sk.id)}
                    />
                    <div className="agent-skill-meta">
                      <div className="agent-skill-title-row">
                        <span className="agent-skill-name">{sk.name}</span>
                        <span className="agent-skill-cat">{sk.category}</span>
                      </div>
                      <div className="agent-skill-summary">{sk.summary}</div>
                    </div>
                  </label>
                  <div className="agent-skill-actions">
                    <button
                      type="button"
                      className="btn tiny ghost"
                      onClick={() => setPreviewSkillId(isPrev ? null : sk.id)}
                    >
                      {isPrev ? tw("ag.collapse") : tw("ag.view")}
                    </button>
                    {!sk.builtin && (
                      <button
                        type="button"
                        className="btn tiny ghost"
                        onClick={() => void handleDeleteCustomSkill(sk.id)}
                      >
                        {tw("ag.delete")}
                      </button>
                    )}
                  </div>
                </div>
              );
            })}
          </div>

          {previewSkill && (
            <div className="agent-skill-preview">
              <div className="agent-skill-preview-head">
                <b>{previewSkill.name}</b>
                <span className="hint mono">{previewSkill.id}</span>
              </div>
              <pre>{previewSkill.content}</pre>
            </div>
          )}
        </div>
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
