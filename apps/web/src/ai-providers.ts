export interface AiProviderPreset {
  id: string;
  name: string;
  defaultBase: string;
  models: string[];
  needsKey: boolean;
  hint: string;
}

export const AI_PROVIDER_PRESETS: AiProviderPreset[] = [
  {
    id: "deepseek",
    name: "DeepSeek",
    defaultBase: "https://api.deepseek.com/v1",
    models: ["deepseek-flash", "deepseek-v4-pro", "deepseek-chat", "deepseek-reasoner"],
    needsKey: true,
    hint: "V4.1 Flash 支持 1M 上下文与视觉看图，官方高性价比",
  },
  {
    id: "siliconflow",
    name: "硅基流动",
    defaultBase: "https://api.siliconflow.cn/v1",
    models: [
      "deepseek-ai/DeepSeek-V4.1-Flash",
      "deepseek-ai/DeepSeek-V3.1",
      "Qwen/Qwen3-235B-A22B",
      "Qwen/Qwen3-VL-32B-Instruct",
    ],
    needsKey: true,
    hint: "国内直连高速，聚合 DeepSeek V4 / Qwen3 系列",
  },
  {
    id: "openai",
    name: "OpenAI",
    defaultBase: "https://api.openai.com/v1",
    models: ["gpt-6.1-sol", "gpt-6-luna", "gpt-6.3-astra", "o4-mini", "gpt-4.1"],
    needsKey: true,
    hint: "OpenAI 官方接口，GPT-6 / 4.1 支持 1M 上下文与视觉（需代理）",
  },
  {
    id: "gemini",
    name: "Google Gemini",
    defaultBase: "https://generativelanguage.googleapis.com/v1beta/openai",
    models: ["gemini-4-hydrogen", "gemini-4-neon", "gemini-3.8-flash", "gemini-3.1-pro", "gemini-2.5-flash"],
    needsKey: true,
    hint: "Gemini OpenAI 兼容端点，全系 1M 上下文与原生视觉（需代理）",
  },
  {
    id: "openrouter",
    name: "OpenRouter",
    defaultBase: "https://openrouter.ai/api/v1",
    models: [
      "deepseek/deepseek-v4.1-flash-1214",
      "anthropic/claude-sonnet-5.5",
      "google/gemini-4-neon",
      "openai/gpt-6.2-sol",
      "openrouter/auto",
    ],
    needsKey: true,
    hint: "多模型聚合平台（Claude 5 / Gemini 4 / GPT-6 / DeepSeek V4）",
  },
  {
    id: "volcengine",
    name: "火山方舟 / 豆包",
    defaultBase: "https://ark.cn-beijing.volces.com/api/v3",
    models: ["doubao-seed-2.2-turbo", "doubao-seed-1.6-thinking", "doubao-seed-1.6-flash", "deepseek-v3-250324"],
    needsKey: true,
    hint: "Doubao-Seed 支持 256K 与原生视觉，也可填接入点 ID (ep-...)",
  },
  {
    id: "dashscope",
    name: "阿里百炼 / 通义",
    defaultBase: "https://dashscope.aliyuncs.com/compatible-mode/v1",
    models: ["qwen4-max", "qwen3.8-flash", "qwen3.8-max", "qwen3-vl-plus", "qwen-plus"],
    needsKey: true,
    hint: "Qwen4 / Qwen3.8 支持 1M 上下文与原生多模态视觉",
  },
  {
    id: "zhipu",
    name: "智谱 GLM",
    defaultBase: "https://open.bigmodel.cn/api/paas/v4",
    models: ["glm-5.4", "glm-5.3-flash", "glm-5.2", "glm-4.7-flash"],
    needsKey: true,
    hint: "GLM-5 系列支持 1M 上下文与多模态输入",
  },
  {
    id: "moonshot",
    name: "Moonshot / Kimi",
    defaultBase: "https://api.moonshot.cn/v1",
    models: ["kimi-k3.1-pro", "kimi-k3", "kimi-k2.5", "kimi-k2-0711-preview"],
    needsKey: true,
    hint: "Kimi K3 系列支持 1M 上下文，K2.5+ 支持视觉",
  },
  {
    id: "ollama",
    name: "本地 Ollama",
    defaultBase: "http://127.0.0.1:11434/v1",
    models: ["qwen3:14b", "qwen3:8b", "qwen3-vl:8b", "deepseek-r1:14b"],
    needsKey: false,
    hint: "纯本地运行，API Key 可留空",
  },
  {
    id: "custom",
    name: "自定义兼容",
    defaultBase: "",
    models: [],
    needsKey: false,
    hint: "任意 OpenAI Chat Completions 兼容接口",
  },
];

export function getAiProviderPreset(id?: string): AiProviderPreset {
  const key = (id ?? "").trim().toLowerCase();
  return AI_PROVIDER_PRESETS.find((p) => p.id === key) ?? AI_PROVIDER_PRESETS[AI_PROVIDER_PRESETS.length - 1]!;
}

export interface ModelCapabilities {
  contextWindow: number;
  supportsVision: boolean | "unknown";
  inputPricePerM?: number;
  outputPricePerM?: number;
  currency?: "CNY" | "USD";
  supportsLiveBalance: boolean;
}

export function getModelCapabilities(providerId?: string, modelName?: string): ModelCapabilities {
  const provider = (providerId ?? "").trim().toLowerCase();
  const model = (modelName ?? "").trim().toLowerCase();
  const supportsLiveBalance = ["deepseek", "siliconflow", "openrouter", "moonshot", "custom"].includes(provider);

  // DeepSeek V4.1 Flash / deepseek-flash (Official: 1M context, native Vision JPEG/PNG/GIF/WebP)
  if (
    model === "deepseek-flash" ||
    model.includes("deepseek-flash") ||
    model.includes("deepseek-v4.1-flash") ||
    model.includes("deepseek-v4-flash")
  ) {
    return {
      contextWindow: 1_000_000,
      supportsVision: true,
      inputPricePerM: 0.3,
      outputPricePerM: 1.2,
      currency: "USD",
      supportsLiveBalance,
    };
  }
  // DeepSeek V4 Pro (Official: 1M context, text/reasoning only)
  if (model.includes("deepseek-v4")) {
    return {
      contextWindow: 1_000_000,
      supportsVision: false,
      inputPricePerM: 1.32,
      outputPricePerM: 3.96,
      currency: "USD",
      supportsLiveBalance,
    };
  }
  // DeepSeek legacy chat / reasoner / V3 / R1 (128K context)
  if (model.includes("deepseek-reasoner") || model.includes("deepseek-r1")) {
    return {
      contextWindow: 128_000,
      supportsVision: false,
      inputPricePerM: 4,
      outputPricePerM: 16,
      currency: "CNY",
      supportsLiveBalance,
    };
  }
  if (model.includes("deepseek-chat") || model.includes("deepseek-v3")) {
    return {
      contextWindow: 128_000,
      supportsVision: false,
      inputPricePerM: 2,
      outputPricePerM: 8,
      currency: "CNY",
      supportsLiveBalance,
    };
  }

  // OpenAI GPT-6 / GPT-5 / GPT-4.1 families (1.05M context, Vision)
  if (model.includes("gpt-6")) {
    const pricing = model.includes("luna")
      ? { inputPricePerM: 0.1, outputPricePerM: 0.5, currency: "USD" as const }
      : model.includes("sol") || model.includes("terra")
        ? { inputPricePerM: 2, outputPricePerM: 10, currency: "USD" as const }
        : { inputPricePerM: 8, outputPricePerM: 40, currency: "USD" as const };
    return {
      contextWindow: 1_047_576,
      supportsVision: true,
      ...pricing,
      supportsLiveBalance,
    };
  }
  if (model.includes("gpt-5")) {
    const isMini = model.includes("mini") || model.includes("nano");
    return {
      contextWindow: 1_047_576,
      supportsVision: true,
      inputPricePerM: isMini ? 0.25 : 1.25,
      outputPricePerM: isMini ? 2 : 10,
      currency: "USD",
      supportsLiveBalance,
    };
  }
  if (model.includes("gpt-4.1")) {
    const isMini = model.includes("mini") || model.includes("nano");
    return {
      contextWindow: 1_047_576,
      supportsVision: true,
      inputPricePerM: isMini ? 0.4 : 2,
      outputPricePerM: isMini ? 1.6 : 8,
      currency: "USD",
      supportsLiveBalance,
    };
  }
  // OpenAI o3 / o4-mini (200K context, Vision)
  if (/(^|[/:_-])o3([/:_-]|$)/.test(model) || model.includes("o4-mini")) {
    const isMini = model.includes("mini");
    return {
      contextWindow: 200_000,
      supportsVision: true,
      inputPricePerM: isMini ? 1.1 : 2,
      outputPricePerM: isMini ? 4.4 : 8,
      currency: "USD",
      supportsLiveBalance,
    };
  }
  // OpenAI GPT-4o family (128K context, Vision)
  if (model.includes("gpt-4o-mini")) {
    return {
      contextWindow: 128_000,
      supportsVision: true,
      inputPricePerM: 0.15,
      outputPricePerM: 0.6,
      currency: "USD",
      supportsLiveBalance,
    };
  }
  if (model.includes("gpt-4o")) {
    return {
      contextWindow: 128_000,
      supportsVision: true,
      inputPricePerM: 2.5,
      outputPricePerM: 10,
      currency: "USD",
      supportsLiveBalance,
    };
  }

  // Google Gemini 4 / 3 / 2.5 family (1M context, native Vision)
  if (model.includes("gemini")) {
    const pricing = model.includes("carbon") || model.includes("argon")
      ? { inputPricePerM: 4, outputPricePerM: 20, currency: "USD" as const }
      : model.includes("hydrogen") || model.includes("neon")
        ? { inputPricePerM: 1.5, outputPricePerM: 7.5, currency: "USD" as const }
        : model.includes("flash-lite")
          ? { inputPricePerM: 0.3, outputPricePerM: 2.5, currency: "USD" as const }
          : model.includes("flash")
            ? { inputPricePerM: 0.75, outputPricePerM: 3.75, currency: "USD" as const }
            : model.includes("pro")
              ? { inputPricePerM: 2, outputPricePerM: 12, currency: "USD" as const }
              : {};
    return {
      contextWindow: 1_048_576,
      supportsVision: true,
      ...pricing,
      supportsLiveBalance,
    };
  }

  // Anthropic Claude 5 / 4.6+ (1M context, Vision) & Claude 3.x (200K)
  if (model.includes("claude")) {
    const isLegacy3 = model.includes("claude-3");
    const contextWindow = isLegacy3 ? 200_000 : 1_000_000;
    if (model.includes("fable") || model.includes("mythos")) {
      return { contextWindow, supportsVision: true, inputPricePerM: 8, outputPricePerM: 40, currency: "USD", supportsLiveBalance };
    }
    if (model.includes("opus")) {
      return { contextWindow, supportsVision: true, inputPricePerM: 4, outputPricePerM: 20, currency: "USD", supportsLiveBalance };
    }
    if (model.includes("sonnet")) {
      return { contextWindow, supportsVision: true, inputPricePerM: 2, outputPricePerM: 10, currency: "USD", supportsLiveBalance };
    }
    if (model.includes("haiku")) {
      return { contextWindow, supportsVision: true, inputPricePerM: 0.1, outputPricePerM: 0.5, currency: "USD", supportsLiveBalance };
    }
    return { contextWindow, supportsVision: true, supportsLiveBalance };
  }

  // Alibaba Qwen4 / Qwen3.5+ / Qwen-Long / Qwen-VL
  if (model.includes("qwen-long")) {
    return {
      contextWindow: 10_000_000,
      supportsVision: false,
      inputPricePerM: 0.5,
      outputPricePerM: 2,
      currency: "CNY",
      supportsLiveBalance,
    };
  }
  if (model.includes("qwen") && model.includes("omni")) {
    return {
      contextWindow: 64_000,
      supportsVision: true,
      supportsLiveBalance,
    };
  }
  if ((model.includes("qwen") && model.includes("vl")) || model.includes("qvq")) {
    const isQwen3 = model.includes("qwen3");
    return {
      contextWindow: isQwen3 ? 256_000 : 128_000,
      supportsVision: true,
      inputPricePerM: 3,
      outputPricePerM: 9,
      currency: "CNY",
      supportsLiveBalance,
    };
  }
  if (
    model.includes("qwen4") ||
    model.includes("qwen3.8") ||
    model.includes("qwen3.7") ||
    model.includes("qwen3.5")
  ) {
    const pricing = model.includes("flash")
      ? { inputPricePerM: 0.3, outputPricePerM: 0.9, currency: "CNY" as const }
      : model.includes("plus")
        ? { inputPricePerM: 0.8, outputPricePerM: 2, currency: "CNY" as const }
        : { inputPricePerM: 2.4, outputPricePerM: 9.6, currency: "CNY" as const };
    return {
      contextWindow: 1_000_000,
      supportsVision: true,
      ...pricing,
      supportsLiveBalance,
    };
  }
  if (model.includes("qwen3")) {
    return {
      contextWindow: 256_000,
      supportsVision: false,
      supportsLiveBalance,
    };
  }
  if (model.includes("qwen")) {
    const pricing = model.includes("turbo")
      ? { inputPricePerM: 0.3, outputPricePerM: 0.6, currency: "CNY" as const }
      : model.includes("plus")
        ? { inputPricePerM: 0.8, outputPricePerM: 2, currency: "CNY" as const }
        : model.includes("max")
          ? { inputPricePerM: 2.4, outputPricePerM: 9.6, currency: "CNY" as const }
          : {};
    return {
      contextWindow: 128_000,
      supportsVision: false,
      ...pricing,
      supportsLiveBalance,
    };
  }

  // Zhipu GLM-5 family (1M context, native multimodal Vision)
  if (model.includes("glm-5")) {
    const isFlash = model.includes("flash");
    return {
      contextWindow: 1_000_000,
      supportsVision: true,
      inputPricePerM: isFlash ? 0.5 : 4,
      outputPricePerM: isFlash ? 1.5 : 16,
      currency: "CNY",
      supportsLiveBalance,
    };
  }
  // Zhipu GLM-4V / GLM-4.5V
  if (model.includes("glm-4v") || model.includes("glm-4.1v") || model.includes("glm-4.5v")) {
    return {
      contextWindow: 128_000,
      supportsVision: true,
      inputPricePerM: 5,
      outputPricePerM: 5,
      currency: "CNY",
      supportsLiveBalance,
    };
  }
  if (model.includes("glm-4")) {
    const isFlash = model.includes("flash");
    return {
      contextWindow: 128_000,
      supportsVision: false,
      inputPricePerM: isFlash ? 0.1 : 5,
      outputPricePerM: isFlash ? 0.1 : 5,
      currency: "CNY",
      supportsLiveBalance,
    };
  }

  // ByteDance Volcengine Doubao-Seed family (256K context, native Vision)
  if (model.includes("doubao-seed") || model.includes("doubao-2")) {
    const isFlash = model.includes("flash") || model.includes("turbo");
    return {
      contextWindow: 256_000,
      supportsVision: true,
      inputPricePerM: isFlash ? 0.5 : 1.5,
      outputPricePerM: isFlash ? 2 : 6,
      currency: "CNY",
      supportsLiveBalance,
    };
  }
  if (model.includes("doubao") && model.includes("vision")) {
    return {
      contextWindow: 128_000,
      supportsVision: true,
      inputPricePerM: 3,
      outputPricePerM: 9,
      currency: "CNY",
      supportsLiveBalance,
    };
  }
  if (model.includes("doubao")) {
    const contextWindow = model.includes("256k") ? 256_000 : model.includes("128k") ? 128_000 : 32_000;
    return {
      contextWindow,
      supportsVision: false,
      inputPricePerM: 0.8,
      outputPricePerM: 2,
      currency: "CNY",
      supportsLiveBalance,
    };
  }

  // Moonshot Kimi K3 (1M context) / K2.5-K2.8 (256K, Vision) / K2 (128K) / v1
  if (model.includes("kimi-k3")) {
    const is256 = model.includes("256k");
    return {
      contextWindow: is256 ? 256_000 : 1_000_000,
      supportsVision: true,
      inputPricePerM: 4,
      outputPricePerM: 16,
      currency: "CNY",
      supportsLiveBalance,
    };
  }
  if (model.includes("kimi-k2.5") || model.includes("kimi-k2.7") || model.includes("kimi-k2.8")) {
    return {
      contextWindow: 256_000,
      supportsVision: true,
      inputPricePerM: 4,
      outputPricePerM: 16,
      currency: "CNY",
      supportsLiveBalance,
    };
  }
  if (model.includes("kimi-k2")) {
    return {
      contextWindow: 128_000,
      supportsVision: false,
      inputPricePerM: 4,
      outputPricePerM: 16,
      currency: "CNY",
      supportsLiveBalance,
    };
  }
  if (model.includes("moonshot-v1")) {
    const contextWindow = model.includes("128k") ? 128_000 : model.includes("32k") ? 32_000 : 8_192;
    return {
      contextWindow,
      supportsVision: false,
      inputPricePerM: 12,
      outputPricePerM: 12,
      currency: "CNY",
      supportsLiveBalance,
    };
  }

  // Open-source / multimodal vision models
  if (
    model.includes("llava") ||
    model.includes("minicpm-v") ||
    model.includes("internvl") ||
    model.includes("pixtral")
  ) {
    return {
      contextWindow: 32_000,
      supportsVision: true,
      supportsLiveBalance,
    };
  }

  // Provider-level defaults for unrecognized custom/newer model names
  const fallbackContext =
    provider === "deepseek" || provider === "gemini" || provider === "openai"
      ? 1_000_000
      : provider === "dashscope" || provider === "zhipu" || provider === "moonshot"
        ? 256_000
        : 128_000;
  return {
    contextWindow: fallbackContext,
    supportsVision: provider === "openai" || provider === "gemini" ? true : "unknown",
    supportsLiveBalance,
  };
}

export function estimateTokens(text: string): number {
  if (!text) return 0;
  let sum = 0;
  for (const ch of text) {
    const cp = ch.codePointAt(0) ?? 0;
    sum += cp >= 0x2e80 ? 0.72 : 0.28;
  }
  return Math.max(text.trim() ? 1 : 0, Math.round(sum));
}

export function formatTokenCount(tokens: number): string {
  const n = Math.max(0, Math.round(tokens));
  if (n < 1000) return String(n);
  if (n >= 1000000) {
    const val = (n / 1000000).toFixed(1);
    return `${val.endsWith(".0") ? val.slice(0, -2) : val}M`;
  }
  if (n >= 100000 || n % 1000 === 0) {
    return `${Math.round(n / 1000)}k`;
  }
  const val = (n / 1000).toFixed(1);
  return `${val.endsWith(".0") ? val.slice(0, -2) : val}k`;
}

export function estimateCostText(
  promptTokens: number,
  completionTokens: number,
  caps: ModelCapabilities,
): string | null {
  if (
    caps.inputPricePerM == null ||
    caps.outputPricePerM == null ||
    !caps.currency ||
    promptTokens + completionTokens <= 0
  ) {
    return null;
  }
  const cost = (promptTokens * caps.inputPricePerM + completionTokens * caps.outputPricePerM) / 1_000_000;
  const sym = caps.currency === "CNY" ? "¥" : "$";
  if (cost < 0.001) return `<${sym}0.001`;
  return `${sym}${cost.toFixed(cost < 0.1 ? 4 : 2)}`;
}
