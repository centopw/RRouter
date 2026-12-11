import {
  createContext,
  useContext,
  useEffect,
  useMemo,
  useState,
  type ReactNode,
} from "react";

export type Theme = "light" | "dark";
export type Density = "compact" | "comfortable";
export type Palette = "alabaster" | "nordic" | "matcha" | "tokyo" | "rose" | "amber";
export type Corners = "crisp" | "bento" | "soft";

const THEME_KEY = "rrouter:theme";
const DENSITY_KEY = "rrouter:density";
const PALETTE_KEY = "rrouter:palette";
const CORNERS_KEY = "rrouter:corners";

const PALETTE_IDS: readonly Palette[] = ["alabaster", "nordic", "matcha", "tokyo", "rose", "amber"];
const CORNER_IDS: readonly Corners[] = ["crisp", "bento", "soft"];

export type PalettePreview = {
  bg: string;
  sidebar: string;
  surface: string;
  elevated: string;
  line: string;
  ink: string;
  muted: string;
  accent: string;
  accentHover: string;
  accentInk: string;
  accentText: string;
  pos: string;
  posTint: string;
  selected: string;
};

export type PaletteMeta = {
  id: Palette;
  name: string;
  vibe: string;
  light: PalettePreview;
  dark: PalettePreview;
};

export const PALETTES: readonly PaletteMeta[] = [
  {
    id: "alabaster",
    name: "Warm Alabaster",
    vibe: "Paper surfaces, burnt terracotta, quiet contrast",
    light: {
      bg: "#f3f1ec",
      sidebar: "#faf9f5",
      surface: "#faf9f5",
      elevated: "#f5f3ed",
      line: "#dfdbd0",
      ink: "#1d1b18",
      muted: "#635e55",
      accent: "#c2410c",
      accentHover: "#9a3412",
      accentInk: "#faf8f5",
      accentText: "#c2410c",
      pos: "#1e6b52",
      posTint: "#e3f2ec",
      selected: "#fceee6",
    },
    dark: {
      bg: "#141311",
      sidebar: "#1c1a17",
      surface: "#1c1a17",
      elevated: "#24211d",
      line: "#38332c",
      ink: "#f5f2eb",
      muted: "#a8a196",
      accent: "#ea580c",
      accentHover: "#f97316",
      accentInk: "#1a0f0a",
      accentText: "#fb923c",
      pos: "#34d399",
      posTint: "#122921",
      selected: "#2d1a12",
    },
  },
  {
    id: "nordic",
    name: "Nordic Slate",
    vibe: "Cool mist, pure white, deep cobalt",
    light: {
      bg: "#EFF3F8",
      sidebar: "#FFFFFF",
      surface: "#FFFFFF",
      elevated: "#f6f8fb",
      line: "#ced3da",
      ink: "#16202E",
      muted: "#666e79",
      accent: "#1D4ED8",
      accentHover: "#1E40AF",
      accentInk: "#ffffff",
      accentText: "#1D4ED8",
      pos: "#0F766E",
      posTint: "#e2efee",
      selected: "#ebeffb",
    },
    dark: {
      bg: "#0D131F",
      sidebar: "#151D2E",
      surface: "#151D2E",
      elevated: "#1e2637",
      line: "#303642",
      ink: "#E6EDF7",
      muted: "#9fa6b3",
      accent: "#3B82F6",
      accentHover: "#60A5FA",
      accentInk: "#08070a",
      accentText: "#60A5FA",
      pos: "#2DD4BF",
      posTint: "#183742",
      selected: "#1b2d4e",
    },
  },
  {
    id: "matcha",
    name: "Matcha Botanical",
    vibe: "Soft sage linen, forest emerald, warm moss",
    light: {
      bg: "#EFF3EE",
      sidebar: "#F9FBF8",
      surface: "#F9FBF8",
      elevated: "#f4f7f2",
      line: "#ced3ce",
      ink: "#16201A",
      muted: "#666e69",
      accent: "#15803D",
      accentHover: "#166534",
      accentInk: "#ffffff",
      accentText: "#157a3b",
      pos: "#4a780f",
      posTint: "#e4ecdc",
      selected: "#e4f0e7",
    },
    dark: {
      bg: "#0E1511",
      sidebar: "#15201A",
      surface: "#15201A",
      elevated: "#1e2923",
      line: "#303833",
      ink: "#E3EDE6",
      muted: "#9da7a1",
      accent: "#10B981",
      accentHover: "#34D399",
      accentInk: "#08070a",
      accentText: "#34D399",
      pos: "#A3E635",
      posTint: "#293c1e",
      selected: "#14382a",
    },
  },
  {
    id: "tokyo",
    name: "Tokyo Indigo",
    vibe: "Lavender mist, electric indigo, cyan signal",
    light: {
      bg: "#F2F1FA",
      sidebar: "#FBFBFF",
      surface: "#FBFBFF",
      elevated: "#f6f6fc",
      line: "#d1d0da",
      ink: "#191826",
      muted: "#6b6a77",
      accent: "#4F46E5",
      accentHover: "#4338CA",
      accentInk: "#ffffff",
      accentText: "#4F46E5",
      pos: "#0F766E",
      posTint: "#dfebee",
      selected: "#ecebfd",
    },
    dark: {
      bg: "#100F1B",
      sidebar: "#181729",
      surface: "#181729",
      elevated: "#212032",
      line: "#33323e",
      ink: "#E8E7F5",
      muted: "#a1a0b0",
      accent: "#6669f1",
      accentHover: "#818CF8",
      accentInk: "#08070a",
      accentText: "#818CF8",
      pos: "#2DD4BF",
      posTint: "#1b313e",
      selected: "#242449",
    },
  },
  {
    id: "rose",
    name: "Rose Quartz",
    vibe: "Warm blush stone, deep rose, sage balance",
    light: {
      bg: "#F8F1F2",
      sidebar: "#FFFBFB",
      surface: "#FFFBFB",
      elevated: "#fbf6f6",
      line: "#d8d0d1",
      ink: "#241619",
      muted: "#75696b",
      accent: "#BE123C",
      accentHover: "#9F1239",
      accentInk: "#ffffff",
      accentText: "#BE123C",
      pos: "#0F766E",
      posTint: "#e2ebea",
      selected: "#f9e6ea",
    },
    dark: {
      bg: "#171113",
      sidebar: "#21181B",
      surface: "#21181B",
      elevated: "#2a2124",
      line: "#3a3335",
      ink: "#F2E7E9",
      muted: "#aba1a3",
      accent: "#E11D48",
      accentHover: "#BE123C",
      accentInk: "#ffffff",
      accentText: "#FB7185",
      pos: "#34D399",
      posTint: "#24322d",
      selected: "#401922",
    },
  },
  {
    id: "amber",
    name: "Solar Studio",
    vibe: "Warm parchment, rich ochre, espresso ink",
    light: {
      bg: "#F6F1E6",
      sidebar: "#FFFCF5",
      surface: "#FFFCF5",
      elevated: "#faf6ed",
      line: "#d6d1c6",
      ink: "#221B10",
      muted: "#736c61",
      accent: "#B45309",
      accentHover: "#92400E",
      accentInk: "#ffffff",
      accentText: "#ac4f09",
      pos: "#0F766E",
      posTint: "#e2ece5",
      selected: "#f8ede0",
    },
    dark: {
      bg: "#15120D",
      sidebar: "#1E1912",
      surface: "#1E1912",
      elevated: "#28221b",
      line: "#38352e",
      ink: "#F2EADB",
      muted: "#aaa397",
      accent: "#D97706",
      accentHover: "#FBBF24",
      accentInk: "#08070a",
      accentText: "#FBBF24",
      pos: "#34D399",
      posTint: "#213325",
      selected: "#3c2810",
    },
  },
];

export const CORNERS: readonly { id: Corners; name: string; hint: string; radius: number }[] = [
  { id: "crisp", name: "Crisp", hint: "Tight 4–8px edges", radius: 8 },
  { id: "bento", name: "Bento", hint: "Balanced 12–16px tiles", radius: 16 },
  { id: "soft", name: "Soft", hint: "Rounded 16–22px surfaces", radius: 22 },
];

function readInitialTheme(): Theme {
  try {
    const stored = window.localStorage.getItem(THEME_KEY);
    if (stored === "dark" || stored === "light") return stored;
  } catch {
  }
  return document.documentElement.dataset.theme === "dark" ? "dark" : "light";
}

function readInitialDensity(): Density {
  try {
    const stored = window.localStorage.getItem(DENSITY_KEY);
    if (stored === "compact" || stored === "comfortable") return stored;
  } catch {
  }
  return document.documentElement.dataset.density === "compact" ? "compact" : "comfortable";
}

function readInitialPalette(): Palette {
  try {
    const stored = window.localStorage.getItem(PALETTE_KEY);
    if (stored && (PALETTE_IDS as readonly string[]).includes(stored)) return stored as Palette;
  } catch {
  }
  const attr = document.documentElement.dataset.palette;
  return attr && (PALETTE_IDS as readonly string[]).includes(attr) ? (attr as Palette) : "alabaster";
}

function readInitialCorners(): Corners {
  try {
    const stored = window.localStorage.getItem(CORNERS_KEY);
    if (stored && (CORNER_IDS as readonly string[]).includes(stored)) return stored as Corners;
  } catch {
  }
  const attr = document.documentElement.dataset.corners;
  return attr && (CORNER_IDS as readonly string[]).includes(attr) ? (attr as Corners) : "bento";
}

type Appearance = {
  theme: Theme;
  density: Density;
  palette: Palette;
  corners: Corners;
  setTheme: (theme: Theme) => void;
  setDensity: (density: Density) => void;
  setPalette: (palette: Palette) => void;
  setCorners: (corners: Corners) => void;
};

const AppearanceContext = createContext<Appearance | null>(null);

export function AppearanceProvider({ children }: { children: ReactNode }) {
  const [theme, setTheme] = useState<Theme>(readInitialTheme);
  const [density, setDensity] = useState<Density>(readInitialDensity);
  const [palette, setPalette] = useState<Palette>(readInitialPalette);
  const [corners, setCorners] = useState<Corners>(readInitialCorners);

  useEffect(() => {
    document.documentElement.dataset.theme = theme;
    document.documentElement.classList.toggle("dark", theme === "dark");
    try {
      window.localStorage.setItem(THEME_KEY, theme);
    } catch {
    }
  }, [theme]);

  useEffect(() => {
    document.documentElement.dataset.density = density;
    try {
      window.localStorage.setItem(DENSITY_KEY, density);
    } catch {
    }
  }, [density]);

  useEffect(() => {
    document.documentElement.dataset.palette = palette;
    try {
      window.localStorage.setItem(PALETTE_KEY, palette);
    } catch {
    }
  }, [palette]);

  useEffect(() => {
    document.documentElement.dataset.corners = corners;
    try {
      window.localStorage.setItem(CORNERS_KEY, corners);
    } catch {
    }
  }, [corners]);

  const value = useMemo<Appearance>(
    () => ({
      theme,
      density,
      palette,
      corners,
      setTheme,
      setDensity,
      setPalette,
      setCorners,
    }),
    [theme, density, palette, corners],
  );

  return <AppearanceContext.Provider value={value}>{children}</AppearanceContext.Provider>;
}

export function useAppearance(): Appearance {
  const value = useContext(AppearanceContext);
  if (!value) throw new Error("useAppearance must be used inside AppearanceProvider");
  return value;
}
