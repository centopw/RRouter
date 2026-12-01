import { lazy, type ComponentType } from "react";

/**
 * A rebuilt binary ships new asset hashes, so a tab opened before the deploy asks for
 * chunks that no longer exist. One reload fetches the new entry point; a flag keeps a
 * genuinely broken build from looping.
 */
const RELOAD_FLAG = "rrouter:chunk-reloaded";

export function isStaleChunk(error: unknown): boolean {
  const message = error instanceof Error ? error.message : String(error);
  return /dynamically imported module|Importing a module script failed|ChunkLoadError/i.test(message);
}

export function page(load: () => Promise<{ default: ComponentType }>) {
  return lazy(async () => {
    try {
      return await load();
    } catch (error) {
      if (isStaleChunk(error)) {
        try {
          if (sessionStorage.getItem(RELOAD_FLAG) !== "1") {
            sessionStorage.setItem(RELOAD_FLAG, "1");
            window.location.reload();
          }
        } catch {
          // Storage is optional. The route boundary offers a manual reload.
        }
      }
      throw error;
    }
  });
}

/**
 * A tab left open across a deploy keeps the old bundle in memory; no HTTP header can
 * replace JavaScript that is already running. Compare the loaded entry chunk with the one
 * the server currently serves, and reload once when they differ. Dev mode has no hashed
 * entry, so the check is a no-op there.
 */
export function watchForNewBuild() {
  const loaded = document.querySelector('script[type="module"][src]')?.getAttribute("src") ?? "";
  const loadedChunk = /assets\/index-[^/]+\.js/.exec(loaded)?.[0];
  if (!loadedChunk) return;
  const RELOADED_KEY = "rrouter:build-reloaded-at";
  let last = 0;
  const check = async () => {
    const now = Date.now();
    if (now - last < 60_000) return;
    last = now;
    try {
      const response = await fetch(`${import.meta.env.BASE_URL}index.html`, { cache: "no-store" });
      if (!response.ok) return;
      const served = /assets\/index-[^/]+\.js/.exec(await response.text())?.[0];
      if (!served || served === loadedChunk) return;
      const reloadedAt = Number(sessionStorage.getItem(RELOADED_KEY) ?? "0");
      if (Date.now() - reloadedAt < 10 * 60_000) return;
      sessionStorage.setItem(RELOADED_KEY, String(Date.now()));
      window.location.reload();
    } catch {
      // Offline or a transient failure: try again on the next focus/tick.
    }
  };
  window.addEventListener("focus", () => void check());
  window.setInterval(() => void check(), 5 * 60_000);
  void check();
}

export function clearChunkReload() {
  try {
    sessionStorage.removeItem(RELOAD_FLAG);
  } catch {
    // The dashboard also works with browser storage disabled.
  }
}
