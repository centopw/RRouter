import type { ReactNode } from "react";
import { IconSquare, Tile } from "./Tile";

export function StarterTile({ icon, title, note, description, preview, children }: {
  icon: ReactNode;
  title: string;
  note: string;
  description: string;
  preview: ReactNode;
  children: ReactNode;
}) {
  return (
    <Tile span="">
      <div className="flex items-center gap-3">
        <IconSquare>{icon}</IconSquare>
        <div className="min-w-0">
          <h3 className="truncate text-body font-semibold">{title}</h3>
          <p className="text-small text-muted">{note}</p>
        </div>
      </div>
      <p className="mt-3 text-small text-muted text-pretty">{description}</p>
      <div className="my-4">{preview}</div>
      <div className="mt-auto flex flex-wrap items-center gap-2">{children}</div>
    </Tile>
  );
}
