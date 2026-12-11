export type Protocol = "openai" | "anthropic";
export type OS = "macos" | "linux" | "windows";
export type Category = "cli" | "ide" | "sdk";
export type ToolId =
  | "omp"
  | "claude-code"
  | "codex"
  | "opencode"
  | "antigravity"
  | "gemini-cli"
  | "qwen-code"
  | "cursor"
  | "windsurf"
  | "cline"
  | "roo-code"
  | "kilo-code"
  | "aider"
  | "continue"
  | "zed"
  | "openai-sdk"
  | "anthropic-sdk"
  | "curl"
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
  category: Category;
  summary: string;
  description: string;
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
export const PROTOCOL_SHORT: Record<Protocol, string> = {
  openai: "OpenAI",
  anthropic: "Anthropic",
};

export const CATEGORIES: Array<{ id: Category; label: string; hint: string }> = [
  { id: "cli", label: "Agents & CLIs", hint: "Terminal agents and coding CLIs" },
  { id: "ide", label: "IDEs & Extensions", hint: "Editor plugins and AI-native IDEs" },
  { id: "sdk", label: "SDKs & HTTP", hint: "Client libraries, curl and env vars" },
];

export const CATEGORY_LABELS: Record<Category, string> = {
  cli: "Agents & CLIs",
  ide: "IDEs & Extensions",
  sdk: "SDKs & HTTP",
};

const lines = (...v: string[]) => v.join("\n");

const OMP_FILE: Record<OS, string> = {
  macos: "~/.omp/agent/models.yml",
  linux: "~/.omp/agent/models.yml",
  windows: "%USERPROFILE%\\.omp\\agent\\models.yml",
};

const QWEN_FILE: Record<OS, string> = {
  macos: "~/.qwen/settings.json",
  linux: "~/.qwen/settings.json",
  windows: "%USERPROFILE%\\.qwen\\settings.json",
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

const exportEnv = (name: string, value: string): Record<OS, string> => ({
  macos: `export ${name}=${value}`,
  linux: `export ${name}=${value}`,
  windows: `$env:${name} = "${value}"`,
});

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
    id: "claude-code",
    name: "Claude Code",
    category: "cli",
    summary: "Anthropic Messages CLI",
    description: "Anthropic's terminal agent, routed through the gateway with a settings file.",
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
    category: "cli",
    summary: "OpenAI Responses CLI",
    description: "OpenAI's terminal agent on the Responses wire, configured in TOML.",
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
      env: exportEnv("RROUTER_API_KEY", key),
      steps: [
        "Open the Codex config file. Create it if it does not exist.",
        "Merge the top-level `model` and `model_provider` settings. Update the `[model_providers.rrouter]` entry if it already exists.",
        "Set `RROUTER_API_KEY` in the same shell, then start `codex`.",
      ],
      note: "Codex appends `/responses` to the `/v1` base URL.",
    }),
  },
  {
    id: "omp",
    name: "OMP",
    category: "cli",
    summary: "Coding agent, provider file",
    description: "The omp agent, one provider entry per wire format in models.yml.",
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
      note: `Use "${model}" as the model id. The two entries are separate on purpose: OpenAI Chat and Anthropic Messages are different wire formats.`,
    }),
  },
  {
    id: "opencode",
    name: "OpenCode",
    category: "cli",
    summary: "Editor agent, JSON config",
    description: "Open-source terminal agent with a provider entry per AI SDK adapter.",
    protocols: ["openai", "anthropic"],
    tested: true,
    build: ({ openai, key, model }) => ({
      file: OPENCODE_FILE,
      lang: "opencode.json",
      code: {
        openai: openCodeConfig(model, openai, "@ai-sdk/openai-compatible"),
        anthropic: openCodeConfig(model, openai, "@ai-sdk/anthropic"),
      },
      env: exportEnv("RROUTER_API_KEY", key),
      steps: [
        "Open the global config; edit the project config instead if you only want this repository.",
        "Add the `rrouter` entry to `provider` and set the top-level `model`.",
        `Set \`RROUTER_API_KEY\`, restart OpenCode, then choose \`rrouter/${model}\` in \`/models\`.`,
      ],
    }),
  },
  {
    id: "antigravity",
    name: "Antigravity",
    category: "cli",
    summary: "Agentic IDE + agy CLI",
    description: "Google's agent-first IDE and its agy CLI, on a custom model endpoint.",
    protocols: ["openai", "anthropic"],
    tested: false,
    build: ({ origin, openai, key, model }) => ({
      lang: "environment",
      code: {
        openai: lines(
          `OPENAI_BASE_URL=${openai}`,
          `OPENAI_API_KEY=${key}`,
          `OPENAI_MODEL=${model}`,
        ),
        anthropic: lines(
          `ANTHROPIC_BASE_URL=${origin}`,
          `ANTHROPIC_AUTH_TOKEN=${key}`,
          `ANTHROPIC_MODEL=${model}`,
        ),
      },
      env: exportEnv("OPENAI_API_KEY", key),
      steps: [
        "Export the block below in the shell that launches `agy`; it reads the endpoint and key on start.",
        "In the Antigravity IDE, open Settings → Models → Custom, pick OpenAI-compatible or Anthropic, and paste the same base URL and key.",
        "Run `agy` and ask which model it is using; the answer must be the gateway model id, not a Google default.",
      ],
      note: "The CLI takes the endpoint from the environment; the IDE stores the same values in its own settings, so set them twice.",
    }),
  },
  {
    id: "gemini-cli",
    name: "Gemini CLI",
    category: "cli",
    summary: "Gemini API base URL",
    description: "Google's open-source CLI; point its base URL and API key at the gateway.",
    protocols: ["openai"],
    tested: false,
    build: ({ origin, key, model }) => ({
      lang: "environment",
      code: {
        openai: lines(
          `GOOGLE_GEMINI_BASE_URL=${origin}`,
          `GEMINI_API_KEY=${key}`,
          `GEMINI_MODEL=${model}`,
        ),
      },
      env: exportEnv("GEMINI_API_KEY", key),
      steps: [
        "Export the three variables in the shell that launches `gemini`, or put them in the `.env` file the CLI loads.",
        "Start `gemini`. It calls `<base URL>/v1beta`; the gateway must expose a Gemini-compatible surface for that path.",
        "If the gateway has no Gemini surface, use an OpenAI-compatible tool from the SDKs & HTTP column instead.",
      ],
      note: "Gemini CLI speaks the native Gemini API, not OpenAI Chat; the base URL is the origin and it appends `/v1beta`.",
    }),
  },
  {
    id: "qwen-code",
    name: "Qwen Code",
    category: "cli",
    summary: "OPENAI_* environment",
    description: "Qwen's CLI fork with an OpenAI-compatible provider and settings file.",
    protocols: ["openai"],
    tested: false,
    build: ({ openai, key, model }) => ({
      file: QWEN_FILE,
      lang: "environment",
      code: {
        openai: lines(
          `OPENAI_BASE_URL=${openai}`,
          `OPENAI_API_KEY=${key}`,
          `OPENAI_MODEL=${model}`,
        ),
      },
      env: exportEnv("OPENAI_API_KEY", key),
      steps: [
        "Export `OPENAI_BASE_URL`, `OPENAI_API_KEY` and `OPENAI_MODEL` in the shell that launches `qwen`.",
        "Alternatively open `~/.qwen/settings.json` and set the same base URL and model under the OpenAI provider block.",
        "Start `qwen` and run `/model`; the gateway model id must appear with no upstream prefix.",
      ],
      note: "Qwen Code appends `/chat/completions`; the base URL carries `/v1`.",
    }),
  },
  {
    id: "cursor",
    name: "Cursor",
    category: "ide",
    summary: "OpenAI-compatible settings",
    description: "Cursor's model settings with an overridden OpenAI base URL.",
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
    id: "windsurf",
    name: "Windsurf",
    category: "ide",
    summary: "Custom OpenAI provider",
    description: "Windsurf's custom-model provider, pointed at the OpenAI-compatible surface.",
    protocols: ["openai"],
    tested: false,
    build: ({ openai, key, model }) => ({
      lang: "values",
      code: {
        openai: lines(`Base URL: ${openai}`, `API key: ${key}`, `Model: ${model}`),
      },
      steps: [
        "Open Windsurf Settings → Models → Add custom model.",
        "Choose OpenAI-compatible as the provider, then paste the base URL and key below.",
        "Save, start a new Cascade chat, and pick the model in the model selector.",
      ],
      note: "Custom models need a Windsurf plan that allows bring-your-own provider keys; the wire format is OpenAI Chat.",
    }),
  },
  {
    id: "cline",
    name: "Cline",
    category: "ide",
    summary: "OpenAI-compatible settings",
    description: "VS Code agent extension with an OpenAI-compatible provider.",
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
    id: "roo-code",
    name: "Roo Code",
    category: "ide",
    summary: "OpenAI or Anthropic provider",
    description: "Roo Code's provider dropdown, on either wire format.",
    protocols: ["openai", "anthropic"],
    tested: false,
    build: ({ origin, openai, key, model }) => ({
      lang: "values",
      code: {
        openai: lines(
          "Provider: OpenAI Compatible",
          `Base URL: ${openai}`,
          `API key: ${key}`,
          `Model ID: ${model}`,
        ),
        anthropic: lines(
          "Provider: Anthropic",
          `Base URL: ${origin}`,
          `API key: ${key}`,
          `Model ID: ${model}`,
        ),
      },
      steps: [
        "Open Roo Code → Settings → Providers.",
        "Pick OpenAI Compatible for `/v1/chat/completions`, or Anthropic for `/v1/messages`; both blocks are below.",
        "Paste the base URL, key and model id, then start a task and check the request in the gateway log.",
      ],
      note: "Roo Code appends the endpoint for the chosen provider; the Anthropic base URL is the origin.",
    }),
  },
  {
    id: "kilo-code",
    name: "Kilo Code",
    category: "ide",
    summary: "OpenAI or Anthropic provider",
    description: "Kilo Code's custom provider, on either wire format.",
    protocols: ["openai", "anthropic"],
    tested: false,
    build: ({ origin, openai, key, model }) => ({
      lang: "values",
      code: {
        openai: lines(
          "Provider: OpenAI Compatible",
          `Base URL: ${openai}`,
          `API key: ${key}`,
          `Model ID: ${model}`,
        ),
        anthropic: lines(
          "Provider: Anthropic",
          `Base URL: ${origin}`,
          `API key: ${key}`,
          `Model ID: ${model}`,
        ),
      },
      steps: [
        "Open Kilo Code → Settings → Providers.",
        "Choose OpenAI Compatible or Anthropic; both value blocks are below.",
        "Paste the base URL, key and model id, then send a one-line prompt and confirm the gateway logs the call.",
      ],
      note: "Kilo Code appends the endpoint for the chosen provider; the Anthropic base URL is the origin.",
    }),
  },
  {
    id: "aider",
    name: "Aider",
    category: "ide",
    summary: "Terminal pair programmer",
    description: "Aider's YAML config for the litellm OpenAI client.",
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
    category: "ide",
    summary: "IDE assistant, YAML config",
    description: "Continue's shared YAML config for VS Code and JetBrains.",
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
    category: "ide",
    summary: "Editor AI, JSON settings",
    description: "Zed's language model settings plus an environment-held key.",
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
      env: exportEnv("OPENAI_API_KEY", key),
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
    category: "sdk",
    summary: "Python or Node script",
    description: "The openai client library with a custom base URL.",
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
          `    base_url="${openai}",`,
          `    api_key="${key}",`,
          ")",
          "",
          "reply = client.chat.completions.create(",
          `    model="${model}",`,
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
    category: "sdk",
    summary: "Python or Node script",
    description: "The anthropic client library pointed at the gateway origin.",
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
          `    base_url="${origin}",`,
          `    api_key="${key}",`,
          ")",
          "",
          "message = client.messages.create(",
          `    model="${model}",`,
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
    id: "curl",
    name: "cURL",
    category: "sdk",
    summary: "Raw HTTP requests",
    description: "Copy-paste HTTP calls for both wire formats, no client library.",
    protocols: ["openai", "anthropic"],
    tested: false,
    build: ({ origin, openai, key, model }) => ({
      lang: "shell",
      code: {
        openai: lines(
          `curl -sS ${openai}/chat/completions \\`,
          `  -H "Authorization: Bearer ${key}" \\`,
          '  -H "Content-Type: application/json" \\',
          `  -d '{"model": "${model}", "messages": [{"role": "user", "content": "Hello"}]}'`,
        ),
        anthropic: lines(
          `curl -sS ${origin}/v1/messages \\`,
          `  -H "x-api-key: ${key}" \\`,
          '  -H "anthropic-version: 2023-06-01" \\',
          '  -H "Content-Type: application/json" \\',
          `  -d '{"model": "${model}", "max_tokens": 256, "messages": [{"role": "user", "content": "Hello"}]}'`,
        ),
      },
      steps: [
        "Paste the command below into a shell. The key goes in the header, so it never leaks to a config file.",
        "Compare the reply with `GET /v1/models`; if the call 404s, the base URL lost or doubled `/v1`.",
      ],
      note: "OpenAI takes `Authorization: Bearer`; Anthropic takes `x-api-key` and an `anthropic-version` header.",
    }),
  },
  {
    id: "generic",
    name: "Any other tool",
    category: "sdk",
    summary: "Environment variables",
    description: "Standard environment variables every OpenAI or Anthropic client understands.",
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
