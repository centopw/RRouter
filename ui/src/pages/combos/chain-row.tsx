import { CaretDownIcon, CaretUpIcon, DotsSixVerticalIcon, XIcon } from "@phosphor-icons/react";
import { useSortable } from "@dnd-kit/sortable";
import { CSS } from "@dnd-kit/utilities";
import { cx } from "../../lib/cx";
import {
  TargetMark,
  targetParts,
  type TargetClassification,
} from "../../components/target-picker";
import type { ComboListing } from "../../lib/api";
import { ListingWarning } from "./listing";

const CONTROL =
  "grid h-8 w-8 shrink-0 place-items-center rounded-lg text-muted transition-colors hover:bg-surface-3 hover:text-fg focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--color-focus-ring)] disabled:pointer-events-none disabled:opacity-30 max-sm:h-11 max-sm:w-11";

export function ChainRow({
  modelRef,
  index,
  total,
  classification,
  listing,
  disabled = false,
  onMove,
  onRemove,
}: {
  modelRef: string;
  index: number;
  total: number;
  classification: TargetClassification;
  listing?: ComboListing | null;
  disabled?: boolean;
  onMove: (delta: number) => void;
  onRemove: () => void;
}) {
  const { attributes, listeners, setNodeRef, transform, transition, isDragging } = useSortable({
    id: modelRef,
    disabled,
  });
  const parts = targetParts(modelRef, classification);
  return (
    <li
      ref={setNodeRef}
      style={{ transform: CSS.Transform.toString(transform), transition }}
      className={cx(
        "flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1 rounded-xl bg-surface-2 px-1.5 py-1.5",
        isDragging && "opacity-80 shadow-[var(--shadow-popover)]",
      )}
    >
      <button
        type="button"
        {...attributes}
        {...listeners}
        disabled={disabled}
        aria-label={`Reorder ${modelRef}`}
        className={cx(CONTROL, "cursor-grab touch-none active:cursor-grabbing")}
      >
        <DotsSixVerticalIcon size={17} aria-hidden />
      </button>
      <span className="w-5 shrink-0 text-center text-small tabular-nums text-muted">{index + 1}</span>
      <TargetMark targetRef={modelRef} classification={classification} size={34} />
      <span className="min-w-0 flex-1 basis-40">
        <span className="block truncate text-body font-medium text-fg" title={modelRef}>
          {parts.name}
        </span>
        <span className="block truncate text-small text-muted">{parts.detail}</span>
      </span>
      <ListingWarning listing={listing} />
      <span className="ml-auto flex items-center gap-0.5">
        <button
          type="button"
          onClick={() => onMove(-1)}
          disabled={disabled || index === 0}
          aria-label={`Move ${modelRef} up`}
          className={CONTROL}
        >
          <CaretUpIcon size={14} aria-hidden />
        </button>
        <button
          type="button"
          onClick={() => onMove(1)}
          disabled={disabled || index === total - 1}
          aria-label={`Move ${modelRef} down`}
          className={CONTROL}
        >
          <CaretDownIcon size={14} aria-hidden />
        </button>
        <button
          type="button"
          onClick={onRemove}
          disabled={disabled}
          aria-label={`Remove ${modelRef}`}
          className={cx(CONTROL, "hover:bg-[var(--color-neg-tint)] hover:text-[var(--color-neg-ink)]")}
        >
          <XIcon size={15} aria-hidden />
        </button>
      </span>
    </li>
  );
}
