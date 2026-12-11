export type Protocol = "openai" | "anthropic";
export type OS = "macos" | "linux" | "windows";
type ToolId =
  | "omp"
  | "claude-code"
  | "codex"
  | "opencode"
  | "cursor"
  | "cline"
  | "aider"
  | "continue"
  | "zed"
  | "openai-sdk"
  | "anthropic-sdk"
  | "generic";

type Ctx = { origin: string; openai: string; key: string; model: string };

type RecipeContent = {
  file?: Record<OS, string>;
  steps: string[];
  code: Partial<Record<Protocol, string>>;
  env?: Record<OS, string>;
  lang: string;
  note?: string;
};

export type Recipe = {
  id: ToolId;
  name: string;
  summary: string;
  protocols: Protocol[];
  tested: boolean;
  build: (ctx: Ctx) => RecipeContent;
};

export const OSES: OS[] = ["macos", "linux", "windows"];
export const OS_LABELS: Record<OS, string> = {
  macos: "macOS",
  linux: "Linux",
  windows: "Windows",
};
export const PROTOCOL_LABELS: Record<Protocol, string> = {
  openai: "OpenAI-compatible",
  anthropic: "Anthropic Messages",
};

const lines = (...v: string[]) => v.join("\n");

const OMP_FILE: Record<OS, string> = {
  macos: "~/.omp/agent/models.yml",
  linux: "~/.omp/agent/models.yml",
  windows: "%USERPROFILE%\\.omp\\agent\\models.yml",
};
const CLAUDE_FILE: Record<OS, string> = {
  macos: "~/.claude/settings.json",
  linux: "~/.claude/settings.json",
  windows: "%USERPROFILE%\\.claude\\settings.json",
};
const CODEX_FILE: Record<OS, string> = {
  macos: "~/.codex/config.toml",
  linux: "~/.codex/config.toml",
  windows: "%USERPROFILE%\\.codex\\config.toml",
};
const OPENCODE_FILE: Record<OS, string> = {
  macos: "~/.config/opencode/opencode.json",
  linux: "~/.config/opencode/opencode.json",
  windows: "%USERPROFILE%\\.config\\opencode\\opencode.json",
};
const AIDER_FILE: Record<OS, string> = {
  macos: "~/.aider.conf.yml",
  linux: "~/.aider.conf.yml",
  windows: "%USERPROFILE%\\.aider.conf.yml",
};
const CONTINUE_FILE: Record<OS, string> = {
  macos: "~/.continue/config.yaml",
  linux: "~/.continue/config.yaml",
  windows: "%USERPROFILE%\\.continue\\config.yaml",
};
const ZED_FILE: Record<OS, string> = {
  macos: "~/.config/zed/settings.json",
  linux: "~/.config/zed/settings.json",
  windows: "%APPDATA%\\Zed\\settings.json",
};

function openCodeConfig(model: string, baseURL: string, npm: string): string {
  return JSON.stringify(
    {
      $schema: "https://opencode.ai/config.json",
      model: `rrouter/${model}`,
      provider: {
        rrouter: {
          npm,
          name: "RRouter",
          options: { baseURL, apiKey: "{env:RROUTER_API_KEY}" },
          models: { [model]: { name: model } },
        },
      },
    },
    null,
    2,
  );
}

export const RECIPES: Recipe[] = [
  {
    id: "omp",
    name: "OMP",
    summary: "Coding agent, provider file",
    protocols: ["openai", "anthropic"],
    tested: true,
    build: ({ origin, openai, key, model }) => ({
      file: OMP_FILE,
      lang: "models.yml",
      code: {
        openai: lines(
          "providers:",
          "  rrouter:",
          `    baseUrl: ${openai}`,
          `    apiKey: ${key}`,
          "    api: openai-completions",
          "    authHeader: true",
          "    disableStrictTools: true",
          "    discovery:",
          "      type: proxy",
        ),
        anthropic: lines(
          "providers:",
          "  rrouter-anthropic:",
          `    baseUrl: ${origin}`,
          `    apiKey: ${key}`,
          "    api: anthropic-messages",
          "    authHeader: true",
          "    disableStrictTools: true",
          "    discovery:",
          "      type: proxy",
        ),
      },
      steps: [
        "Open the file. If the agent directory does not exist, run `omp` once to create it, then edit `models.yml`.",
        "Merge the provider under the existing `providers:` key; keep your other providers.",
        "Start a new omp session. The OpenAI entry serves `rrouter/<model>`, the Anthropic entry serves `rrouter-anthropic/<model>`.",
      ],
      note: `Use \"${model}\" as the model id. The two entries are separate on purpose: OpenAI Chat and Anthropic Messages are different wire formats.`,
    }),
  },
  {
    id: "claude-code",
    name: "Claude Code",
    summary: "Anthropic Messages CLI",
    protocols: ["anthropic"],
    tested: true,
    build: ({ origin, key, model }) => ({
      file: CLAUDE_FILE,
      lang: "settings.json",
      code: {
        anthropic: JSON.stringify(
          {
            $schema: "https://json.schemastore.org/claude-code-settings.json",
            env: {
              ANTHROPIC_BASE_URL: origin,
              ANTHROPIC_AUTH_TOKEN: key,
              ANTHROPIC_MODEL: model,
            },
          },
          null,
          2,
        ),
      },
      steps: [
        "Open the user settings file. Create it if it does not exist.",
        "Merge the `env` block with any existing settings; do not replace your permissions or hooks.",
        "Start `claude`, then run `/status` and confirm the gateway endpoint is active.",
      ],
      note: "Claude Code appends `/v1/messages`; the base URL is the origin, without `/v1`.",
    }),
  },
  {
    id: "codex",
    name: "Codex CLI",
    summary: "OpenAI Responses CLI",
    protocols: ["openai"],
    tested: true,
    build: ({ openai, key, model }) => ({
      file: CODEX_FILE,
      lang: "config.toml",
      code: {
        openai: lines(
          "# Replace any existing model / model_provider lines; a second copy is a duplicate-key error.",
          `model = "${model}"`,
          'model_provider = "rrouter"',
          "",
          "[model_providers.rrouter]",
          'name = "RRouter"',
          `base_url = "${openai}"`,
          'env_key = "RROUTER_API_KEY"',
          'wire_api = "responses"',
        ),
      },
      env: {
        macos: `export RROUTER_API_KEY=${key}`,
        linux: `export RROUTER_API_KEY=${key}`,
        windows: `$env:RROUTER_API_KEY = "${key}"`,
      },
      steps: [
        "Open the Codex config file. Create it if it does not exist.",
        "Merge the top-level `model` and `model_provider` settings. Update the `[model_providers.rrouter]` entry if it already exists.",
        "Set `RROUTER_API_KEY` in the same shell, then start `codex`.",
      ],
      note: "Codex appends `/responses` to the `/v1` base URL.",
    }),
  },
  {
    id: "opencode",
    name: "OpenCode",
    summary: "Editor agent, JSON config",
    protocols: ["openai", "anthropic"],
    tested: true,
    build: ({ openai, key, model }) => ({
      file: OPENCODE_FILE,
      lang: "opencode.json",
      code: {
        openai: openCodeConfig(model, openai, "@ai-sdk/openai-compatible"),
        anthropic: openCodeConfig(model, openai, "@ai-sdk/anthropic"),
      },
      env: {
        macos: `export RROUTER_API_KEY=${key}`,
        linux: `export RROUTER_API_KEY=${key}`,
        windows: `$env:RROUTER_API_KEY = "${key}"`,
      },
      steps: [
        "Open the global config; edit the project config instead if you only want this repository.",
        "Add the `rrouter` entry to `provider` and set the top-level `model`.",
        `Set \`RROUTER_API_KEY\`, restart OpenCode, then choose \`rrouter/${model}\` in \`/models\`.`,
      ],
    }),
  },
  {
    id: "cursor",
    name: "Cursor",
    summary: "OpenAI-compatible settings",
    protocols: ["openai"],
    tested: false,
    build: ({ openai, key, model }) => ({
      lang: "values",
      code: {
        openai: lines(`Base URL: ${openai}`, `API key: ${key}`, `Model: ${model}`),
      },
      steps: [
        "Open Cursor Settings → Models.",
        "Enable the OpenAI API key, then set Override OpenAI Base URL to the value below.",
        "Paste the gateway key. Add the model id if Cursor does not discover it automatically.",
      ],
      note: "Cursor handles the OpenAI wire format only; use the `/v1` base URL.",
    }),
  },
  {
    id: "cline",
    name: "Cline",
    summary: "OpenAI-compatible settings",
    protocols: ["openai"],
    tested: false,
    build: ({ openai, key, model }) => ({
      lang: "values",
      code: {
        openai: lines(`Base URL: ${openai}`, `API key: ${key}`, `Model ID: ${model}`),
      },
      steps: [
        "Open Cline → Settings → API Configuration.",
        "Choose OpenAI Compatible.",
        "Paste the base URL, key, and model id below.",
      ],
      note: "Cline handles the OpenAI wire format only; use the `/v1` base URL.",
    }),
  },
  {
    id: "aider",
    name: "Aider",
    summary: "Terminal pair programmer",
    protocols: ["openai"],
    tested: false,
    build: ({ openai, key, model }) => ({
      file: AIDER_FILE,
      lang: "aider.conf.yml",
      code: {
        openai: lines(
          `openai-api-base: ${openai}`,
          `openai-api-key: ${key}`,
          `model: openai/${model}`,
        ),
      },
      steps: [
        "Open `~/.aider.conf.yml`; create it if it does not exist.",
        "Merge the three keys with any existing settings.",
        "Run `aider`, or pass the same values on the command line with `--openai-api-base`.",
      ],
      note: "Aider prefixes the model with `openai/` for the litellm client; the gateway still receives the full model ref.",
    }),
  },
  {
    id: "continue",
    name: "Continue",
    summary: "IDE assistant, YAML config",
    protocols: ["openai"],
    tested: false,
    build: ({ openai, key, model }) => ({
      file: CONTINUE_FILE,
      lang: "config.yaml",
      code: {
        openai: lines(
          "name: rrouter",
          "version: 0.0.1",
          "schema: v1",
          "models:",
          `  - name: ${model}`,
          "    provider: openai",
          `    model: ${model}`,
          `    apiBase: ${openai}`,
          `    apiKey: ${key}`,
          "    roles:",
          "      - chat",
          "      - edit",
        ),
      },
      steps: [
        "Open the Continue config; the VS Code and JetBrains extensions share it.",
        "Add the model entry under `models`; keep your other assistants.",
        "Reload the Continue panel and select the model in the model picker.",
      ],
      note: "Continue appends `/chat/completions`; `apiBase` includes `/v1`.",
    }),
  },
  {
    id: "zed",
    name: "Zed",
    summary: "Editor AI, JSON settings",
    protocols: ["openai"],
    tested: false,
    build: ({ openai, key, model }) => ({
      file: ZED_FILE,
      lang: "settings.json",
      code: {
        openai: JSON.stringify(
          {
            language_models: {
              openai: {
                api_url: openai,
                available_models: [
                  { name: model, display_name: model, max_tokens: 128000 },
                ],
              },
            },
          },
          null,
          2,
        ),
      },
      env: {
        macos: `export OPENAI_API_KEY=${key}`,
        linux: `export OPENAI_API_KEY=${key}`,
        windows: `$env:OPENAI_API_KEY = "${key}"`,
      },
      steps: [
        "Open the Zed settings file; create it if it does not exist.",
        "Merge the `language_models.openai` block with your existing settings.",
        "Export `OPENAI_API_KEY` in the shell that launches Zed, then pick the model in the agent panel.",
      ],
      note: "Zed reads the key from the environment, not from settings.json.",
    }),
  },
  {
    id: "openai-sdk",
    name: "OpenAI SDK",
    summary: "Python or Node script",
    protocols: ["openai"],
    tested: true,
    build: ({ openai, key, model }) => ({
      file: { macos: "main.py", linux: "main.py", windows: "main.py" },
      lang: "python",
      code: {
        openai: lines(
          "from openai import OpenAI",
          "",
          "client = OpenAI(",
          `    base_url=\"${openai}\",`,
          `    api_key=\"${key}\",`,
          ")",
          "",
          "reply = client.chat.completions.create(",
          `    model=\"${model}\",`,
          '    messages=[{"role": "user", "content": "Hello"}],',
          ")",
          "print(reply.choices[0].message.content)",
        ),
      },
      steps: [
        "Create the script in your project and install the SDK (`pip install openai`).",
        "Run it. The key is the gateway key, not an upstream provider key.",
      ],
      note: "The OpenAI SDK appends `/chat/completions`; `base_url` includes `/v1`.",
    }),
  },
  {
    id: "anthropic-sdk",
    name: "Anthropic SDK",
    summary: "Python or Node script",
    protocols: ["anthropic"],
    tested: true,
    build: ({ origin, key, model }) => ({
      file: { macos: "main.py", linux: "main.py", windows: "main.py" },
      lang: "python",
      code: {
        anthropic: lines(
          "from anthropic import Anthropic",
          "",
          "client = Anthropic(",
          `    base_url=\"${origin}\",`,
          `    api_key=\"${key}\",`,
          ")",
          "",
          "message = client.messages.create(",
          `    model=\"${model}\",`,
          "    max_tokens=1024,",
          '    messages=[{"role": "user", "content": "Hello"}],',
          ")",
          "print(message.content[0].text)",
        ),
      },
      steps: [
        "Create the script in your project and install the SDK (`pip install anthropic`).",
        "Run it. The key is the gateway key; no Anthropic account is required in the client.",
      ],
      note: "The Anthropic SDK appends `/v1/messages`; `base_url` is the origin.",
    }),
  },
  {
    id: "generic",
    name: "Any other tool",
    summary: "Environment variables",
    protocols: ["openai", "anthropic"],
    tested: false,
    build: ({ origin, openai, key, model }) => ({
      lang: "environment",
      code: {
        openai: lines(`OPENAI_BASE_URL=${openai}`, `OPENAI_API_KEY=${key}`, `OPENAI_MODEL=${model}`),
        anthropic: lines(
          `ANTHROPIC_BASE_URL=${origin}`,
          `ANTHROPIC_AUTH_TOKEN=${key}`,
          `ANTHROPIC_MODEL=${model}`,
        ),
      },
      steps: [
        "Put the values in the tool's environment, `.env`, or provider settings.",
        "Restart the tool and check `GET /v1/models` with the same key.",
      ],
      note: "OpenAI-compatible tools use the `/v1` base URL; Anthropic tools use the origin.",
    }),
  },
];

export function defaultOs(): OS {
  if (typeof navigator === "undefined") return "macos";
  if (/windows/i.test(navigator.userAgent)) return "windows";
  if (/mac/i.test(navigator.userAgent)) return "macos";
  return "linux";
}
