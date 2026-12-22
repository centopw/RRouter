import { useEffect, useRef, useState, type KeyboardEvent as ReactKeyboardEvent } from "react";
import { MagicWand, PaperPlaneRight, Square } from "@phosphor-icons/react";
import { Button, cx } from "../../components/ui";
import { rewritePrompt } from "../../lib/api";

export type ComposerProps = {
  draft: string;
  onDraftChange: (value: string) => void;
  model: string;
  modelLabel: string;
  apiKey: string;
  needsKey: boolean;
  streaming: boolean;
  roomy: boolean;
  onSend: () => void;
  onAbortStream: () => void;
};

export function Composer({
  draft, onDraftChange, model, modelLabel, apiKey, needsKey, streaming, roomy, onSend, onAbortStream,
}: ComposerProps) {

  const [enhancing, setEnhancing] = useState(false);
  const [enhanceError, setEnhanceError] = useState<string | null>(null);
  const [undoDraft, setUndoDraft] = useState<string | null>(null);

  const enhanceAbortRef = useRef<AbortController | null>(null);
  const keyMissing = needsKey && apiKey.trim() === "";

  useEffect(() => {
    if (!enhancing) return;
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") enhanceAbortRef.current?.abort();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [enhancing]);

  useEffect(
    () => () => {
      enhanceAbortRef.current?.abort();
    },
    [],
  );

  const canSend = draft.trim() !== "" && model !== "" && !streaming && !enhancing && !keyMissing;
  const sendBlocker = keyMissing
    ? "The playground key is not ready yet"
    : model === ""
      ? "Choose a model first"
      : draft.trim() === ""
        ? "Type a message first"
        : null;
  const enhanceBlocker =
    apiKey === ""
      ? "The playground key is not ready yet"
      : model === ""
        ? "Choose a model first"
        : draft.trim() === ""
          ? "Type a draft first"
          : null;
  const canEnhance = enhanceBlocker === null && !streaming && !enhancing;

  const onComposerKeyDown = (event: ReactKeyboardEvent<HTMLTextAreaElement>) => {
    if (event.key === "Enter" && (event.metaKey || event.ctrlKey)) {
      event.preventDefault();
      if (canSend) onSend();
    } else if (event.key === "Escape") {
      if (streaming) {
        event.preventDefault();
        onAbortStream();
      } else if (enhancing) {
        event.preventDefault();
        enhanceAbortRef.current?.abort();
      }
    }
  };

  const enhance = () => {
    const text = draft.trim();
    if (!text || model === "" || apiKey === "" || streaming || enhancing) return;
    const controller = new AbortController();
    enhanceAbortRef.current = controller;
    setUndoDraft(draft);
    setEnhanceError(null);
    setEnhancing(true);
    void (async () => {
      try {
        const rewrite = await rewritePrompt({
          draft: text,
          model,
          key: apiKey,
          signal: controller.signal,
          onText: (soFar) => onDraftChange(soFar),
        });
        if (rewrite.trim() === "") setEnhanceError("The model returned an empty rewrite.");
      } catch (error) {
        if (!controller.signal.aborted) {
          setEnhanceError(error instanceof Error ? error.message : String(error));
        }
      } finally {
        if (enhanceAbortRef.current === controller) enhanceAbortRef.current = null;
        setEnhancing(false);
      }
    })();
  };

  const undoEnhance = () => {
    if (undoDraft === null) return;
    onDraftChange(undoDraft);
    setUndoDraft(null);
  };

  return (
    <section
      aria-label="Your message"
      className={cx("flex shrink-0 flex-col rounded-2xl bg-surface p-3", roomy && "lg:min-h-[170px] lg:flex-1")}
    >
      <textarea
        value={draft}
        onChange={(event) => {
          onDraftChange(event.target.value);
          setUndoDraft(null);
        }}
        onKeyDown={onComposerKeyDown}
        rows={roomy ? 3 : 2}
        aria-label="Message"
        placeholder={model ? `Write a message to ${modelLabel}` : "Choose a model to start"}
        className={cx(
          "block w-full resize-none overflow-y-auto rounded-xl bg-transparent px-2.5 py-2 text-body leading-relaxed text-fg placeholder:text-muted focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--color-focus-ring)]",
          roomy ? "min-h-[84px] flex-1" : "min-h-[60px] max-h-[30dvh]",
        )}
      />
      {enhanceError ? <p role="alert" className="px-2.5 pt-1 text-small text-neg">{enhanceError}</p> : null}
      <div className="mt-2 flex flex-wrap items-center gap-2">
        {enhancing ? (
          <Button size="lg" variant="secondary" onClick={() => enhanceAbortRef.current?.abort()}>
            <Square size={12} weight="fill" aria-hidden />
            Stop rewriting
          </Button>
        ) : (
          <Button
            size="lg"
            variant="secondary"
            onClick={enhance}
            disabled={!canEnhance}
            title={enhanceBlocker ?? "Rewrite the draft with this model"}
          >
            <MagicWand size={17} aria-hidden />
            Improve
          </Button>
        )}
        {undoDraft !== null && !enhancing ? <Button size="lg" onClick={undoEnhance}>Undo</Button> : null}
        <span className="ml-auto hidden text-small text-muted sm:inline">
          {streaming ? "Esc to stop" : "⌘ Enter to send"}
        </span>
        {streaming ? (
          <Button size="lg" variant="secondary" className="max-sm:ml-auto" onClick={onAbortStream}>
            <Square size={12} weight="fill" aria-hidden />
            Stop
          </Button>
        ) : (
          <Button
            size="lg"
            variant="primary"
            className="max-sm:ml-auto"
            onClick={onSend}
            disabled={!canSend}
            title={sendBlocker ?? undefined}
          >
            Send
            <PaperPlaneRight size={16} weight="fill" aria-hidden />
          </Button>
        )}
      </div>
    </section>
  );
}
