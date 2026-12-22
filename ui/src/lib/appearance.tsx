import { createContext, useContext, useEffect, useMemo, useState, type ReactNode } from "react";
import { swapView } from "./view-transition";

export type Theme = "light" | "dark";

const THEME_KEY = "rrouter:theme";

function readInitialTheme(): Theme {
  return document.documentElement.dataset.theme === "dark" ? "dark" : "light";
}

export type Appearance = { theme: Theme; setTheme: (theme: Theme) => void };

const AppearanceContext = createContext<Appearance | null>(null);

export function AppearanceProvider({ children }: { children: ReactNode }) {
  const [theme, setTheme] = useState<Theme>(readInitialTheme);

  useEffect(() => {
    document.documentElement.dataset.theme = theme;
  }, [theme]);

  const value = useMemo<Appearance>(
    () => ({
      theme,
      setTheme: (next) => {
        try {
          window.localStorage.setItem(THEME_KEY, next);
        } catch {
        }
        swapView(() => {
          document.documentElement.dataset.theme = next;
          setTheme(next);
        });
      },
    }),
    [theme],
  );

  return <AppearanceContext.Provider value={value}>{children}</AppearanceContext.Provider>;
}

export function useAppearance(): Appearance {
  const value = useContext(AppearanceContext);
  if (!value) throw new Error("useAppearance must be used inside AppearanceProvider");
  return value;
}
