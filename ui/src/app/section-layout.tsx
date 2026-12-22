import { useMemo } from "react";
import { Outlet } from "react-router-dom";
import { useIsAdmin } from "../lib/queries";
import { sectionTabs, type Section } from "./navigation";
import { SectionTabsContext } from "../components/section-tabs";

export function SectionLayout({ surface }: { surface: Section }) {
  const isAdmin = useIsAdmin();
  const value = useMemo(
    () => ({ label: `${surface} sections`, tabs: sectionTabs(surface, isAdmin) }),
    [surface, isAdmin],
  );
  return (
    <SectionTabsContext value={value}>
      <Outlet />
    </SectionTabsContext>
  );
}
