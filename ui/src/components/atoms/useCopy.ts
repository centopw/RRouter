import { useEffect, useRef, useState } from "react";
import { useToast } from "../toast";

/** Plain HTTP deployments may only support the selection-based clipboard API. */
function copySelection(value: string): boolean {
  const previous = document.activeElement;
  const area = document.createElement("textarea");
  area.value = value;
  area.readOnly = true;
  area.style.cssText = "position:fixed;left:0;top:0;opacity:0";
  // Focus must stay inside the active modal when its focus trap is enabled.
  const host = previous?.closest('[role="dialog"], [role="alertdialog"]') ?? document.body;
  host.appendChild(area);
  try {
    area.select();
    area.setSelectionRange(0, value.length);
    return document.execCommand("copy");
  } catch {
    return false;
  } finally {
    area.remove();
    if (previous instanceof HTMLElement) previous.focus({ preventScroll: true });
  }
}

export function useCopy(): [string | null, (value: string) => void] {
  const [copied, setCopied] = useState<string | null>(null);
  const [revision, setRevision] = useState(0);
  const latest = useRef(0);
  const toast = useToast();
  useEffect(() => () => { latest.current++; }, []);
  useEffect(() => {
    if (copied === null) return;
    const timer = window.setTimeout(() => setCopied(null), 1_500);
    return () => window.clearTimeout(timer);
  }, [copied, revision]);

  async function copy(value: string) {
    const attempt = ++latest.current;
    let success = false;
    try {
      await navigator.clipboard.writeText(value);
      success = true;
    } catch {
      if (attempt === latest.current) success = copySelection(value);
    }
    if (attempt !== latest.current) return;
    if (success) {
      setCopied(value);
      setRevision(attempt);
    } else {
      setCopied(null);
      toast.error("Clipboard unavailable", "Allow clipboard access or select the text and copy it manually.");
    }
  }
  return [copied, copy];
}
