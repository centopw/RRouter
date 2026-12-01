import {
  Children,
  Fragment,
  useEffect,
  isValidElement,
  useId,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react";
import * as Popover from "@radix-ui/react-popover";
import { cx } from "../../lib/cx";
import { CaretDown, Check, MagnifyingGlass, X } from "@phosphor-icons/react";
import { control, controlInvalid } from "./Input";

type Option = { value: string; label: string; group?: string; disabled?: boolean };

function readOptions(children: ReactNode, group?: string, disabledGroup = false): Option[] {
  const out: Option[] = [];
  Children.forEach(children, (child) => {
    if (!isValidElement(child)) return;
    const props = child.props as { value?: unknown; children?: ReactNode; label?: string; disabled?: boolean };
    if (child.type === "option") {
      const raw = props.children;
      const label = Children.toArray(raw)
        .map((part) => (typeof part === "string" || typeof part === "number" ? String(part) : ""))
        .join("")
        .trim();
      out.push({ value: String(props.value ?? label), label, group, disabled: Boolean(disabledGroup || props.disabled) });
    } else if (child.type === "optgroup") {
      out.push(...readOptions(props.children, props.label, Boolean(props.disabled)));
    } else if (child.type === Fragment) {
      out.push(...readOptions(props.children, group, disabledGroup));
    }
  });
  return out;
}

/**
 * Searchable dropdown on Radix Popover. Same `value`/`onChange`/`<option>` surface as
 * before and the same filter-as-you-type behaviour, with positioning, outside dismissal
 * and focus containment from Radix.
 */
export function Select({
  value,
  onChange,
  children,
  ariaLabel,
  disabled,
  invalid = false,
  id,
  "aria-describedby": ariaDescribedBy,
  className,
  plain = false,
  footer,
}: {
  value: string;
  onChange: (v: string) => void;
  children: ReactNode;
  ariaLabel: string;
  disabled?: boolean;
  invalid?: boolean;
  id?: string;
  "aria-describedby"?: string;
  className?: string;
  /** Borderless trigger for a composer: the menu still has the full popover. */
  plain?: boolean;
  /** Persistent controls under the option list, outside its scroll area. */
  footer?: ReactNode;
}) {
  const options = useMemo(() => readOptions(children), [children]);
  const selected = options.find((option) => option.value === value);
  // A saved value that is no longer offered must not look like an empty field.
  const stale = value !== "" && !selected;
  const shown = selected?.label ?? (stale ? `Unknown (${value})` : "select…");
  const triggerLabel = selected ? `${ariaLabel}: ${selected.label}` : stale ? `${ariaLabel}: Unknown (${value})` : ariaLabel;
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  const [cursor, setCursor] = useState<string | null>(null);
  const search = useRef<HTMLInputElement>(null);
  const list = useRef<HTMLDivElement>(null);
  const trigger = useRef<HTMLButtonElement>(null);
  const listId = useId();

  const filtered = useMemo(() => {
    const needle = query.trim().toLowerCase();
    if (!needle) return options;
    return options.filter(
      (option) =>
        option.label.toLowerCase().includes(needle) ||
        option.value.toLowerCase().includes(needle) ||
        (option.group?.toLowerCase().includes(needle) ?? false),
    );
  }, [options, query]);

  /**
   * Group consecutive options so the popover reads as provider sections rather than a
   * flat list with a repeated right-hand badge. Filtering keeps each option's index in
   * `filtered`, which is also the keyboard cursor.
   */
  const groups = useMemo(() => {
    const out: Array<{ label?: string; items: Array<{ option: Option; index: number }> }> = [];
    filtered.forEach((option, index) => {
      const last = out[out.length - 1];
      if (last && last.label === option.group) {
        last.items.push({ option, index });
      } else {
        out.push({ label: option.group, items: [{ option, index }] });
      }
    });
    return out;
  }, [filtered]);

  const enabled = useMemo(() => filtered.filter((option) => !option.disabled), [filtered]);
  const active = enabled.find((option) => option.value === cursor) ?? enabled[0];
  const activeId = active ? `${listId}-${filtered.indexOf(active)}` : undefined;

  /**
   * What the list currently holds, for the live region beside the trigger. Empty while
   * closed, so opening and filtering are the only things that ever read out.
   */
  const status = !open
    ? ""
    : filtered.length === 0
      ? "No matching options"
      : `${filtered.length} matching ${filtered.length === 1 ? "option" : "options"}`;

  useEffect(() => {
    if (!open || !activeId) return;
    // Scoped to the list: a `useId` value is a valid id but not a valid CSS identifier, so
    // this matches on the attribute rather than on `getElementById` across the document.
    list.current?.querySelector<HTMLElement>(`[id="${activeId}"]`)?.scrollIntoView({ block: "nearest" });
  }, [open, activeId]);

  const changeOpen = (next: boolean) => {
    if (next) {
      setQuery("");
      setCursor(value);
    }
    setOpen(next);
  };

  const choose = (option: Option) => {
    if (option.disabled) return;
    onChange(option.value);
    setOpen(false);
  };

  const navigate = (event: React.KeyboardEvent) => {
    if (!active || event.nativeEvent.isComposing) return;
    const index = enabled.indexOf(active);
    let next = index;
    switch (event.key) {
      case "ArrowDown": next = Math.min(index + 1, enabled.length - 1); break;
      case "ArrowUp": next = Math.max(0, index - 1); break;
      case "Home":
      case "End":
        if (event.target === search.current) return;
        next = event.key === "Home" ? 0 : enabled.length - 1;
        break;
      case " ":
        if (event.target === search.current) return;
        // Space and Enter both commit the active option in an unfiltered listbox.
      case "Enter":
        event.preventDefault();
        choose(active);
        return;
      default: return;
    }
    event.preventDefault();
    setCursor(enabled[next]?.value ?? null);
  };

  return (
    <Popover.Root open={open} onOpenChange={changeOpen}>
      <Popover.Trigger asChild>
        <button
          id={id}
          ref={trigger}
          type="button"
          disabled={disabled}
          aria-label={triggerLabel}
          aria-invalid={invalid || undefined}
          aria-describedby={ariaDescribedBy}
          aria-haspopup="listbox"
          aria-expanded={open}
          aria-controls={open ? listId : undefined}
          onKeyDown={(event) => {
            if (event.key === "ArrowDown" || event.key === "ArrowUp") {
              event.preventDefault();
              changeOpen(true);
            }
          }}
          className={cx(
            plain
              ? "flex h-8 w-full min-w-0 items-center justify-between gap-2 rounded-full border border-transparent bg-transparent px-2 text-left text-small text-ink-soft hover:bg-surface-3 focus-visible:border-[var(--color-focus-ring)] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[var(--color-focus-ring)]/20"
              : cx(control, "flex items-center justify-between gap-2 text-left"),
            !plain && open && "border-[var(--color-focus-ring)] ring-2 ring-[var(--color-focus-ring)]/25",
            !plain && invalid && controlInvalid,
            className,
          )}
        >
          <span className={cx("truncate", selected ? "text-fg" : stale ? "text-[var(--color-warn-ink)]" : "text-faint")}>
            {shown}
          </span>
          <CaretDown size={12} aria-hidden className="shrink-0 text-faint" />
        </button>
      </Popover.Trigger>
      {/*
        Live region for the result count. It sits outside the popover and stays mounted for
        the life of the field: a region that is inserted together with its text is not
        reliably announced, and the list going empty or shrinking is otherwise silent.
      */}
      <span role="status" aria-live="polite" className="sr-only">
        {status}
      </span>
      <Popover.Portal>
        <Popover.Content
          onOpenAutoFocus={(event) => {
            event.preventDefault();
            (search.current ?? list.current)?.focus({ preventScroll: true });
          }}
          align="start"
          side="bottom"
          sideOffset={6}
          collisionPadding={12}
          sticky="always"
          className="popover-panel z-[var(--z-popover-portal)] flex max-h-[var(--radix-popover-content-available-height)] max-w-[min(360px,calc(100vw-24px))] flex-col overflow-hidden rounded-[var(--radius-overlay)] border border-[var(--color-line-strong)] bg-surface shadow-[var(--shadow-popover)] focus:outline-none"
          style={{ width: "min(360px, max(220px, var(--radix-popover-trigger-width)))" }}
        >
          {options.length > 4 ? (
            <div className="flex items-center gap-2 border-b border-line bg-surface px-2.5 py-2 focus-within:border-[var(--color-focus-ring)] focus-within:ring-2 focus-within:ring-[var(--color-focus-ring)]/20">
              <MagnifyingGlass size={14} aria-hidden className="text-faint" />
              <input
                ref={search}
                role="combobox"
                aria-expanded
                aria-autocomplete="list"
                aria-activedescendant={activeId}
                value={query}
                onChange={(event) => {
                  setQuery(event.target.value);
                  setCursor(null);
                }}
                onKeyDown={navigate}
                placeholder="Filter options…"
                aria-label={`filter ${ariaLabel}`}
                aria-controls={listId}
                className="h-6 w-full bg-transparent text-small text-fg placeholder:text-faint focus:outline-none focus-visible:outline-none"
              />
              {query && (
                <button type="button" aria-label="Clear filter"
                  className="shrink-0 rounded p-1.5 text-faint hover:text-fg focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--color-focus-ring)]"
                  onClick={() => { setQuery(""); setCursor(value); search.current?.focus(); }}>
                  <X size={14} aria-hidden />
                </button>
              )}
            </div>
          ) : null}
          <div ref={list} id={listId} role="listbox" aria-label={ariaLabel}
            aria-activedescendant={activeId} tabIndex={options.length > 4 ? -1 : 0}
            onKeyDown={navigate} className="min-h-0 max-h-72 overflow-y-auto py-1 focus:outline-none">
              {filtered.length === 0 ? (
                <div className="px-3 py-2 text-small text-faint">No matching options</div>
              ) : (
                groups.map((group, groupIndex) => (
                  <div
                    key={`${group.label ?? ""}:${groupIndex}`}
                    role={group.label ? "group" : undefined}
                    aria-label={group.label}
                  >
                    {group.label ? (
                      <div
                        aria-hidden
                        className="px-3 pb-1 pt-2 text-caption font-medium tracking-wide text-faint"
                      >
                        {group.label}
                      </div>
                    ) : null}
                    {group.items.map(({ option, index }) => (
                      <button
                        key={`${option.group ?? ""}:${option.value}`}
                        type="button"
                        role="option"
                        id={`${listId}-${index}`}
                        tabIndex={-1}
                        aria-selected={option.value === value}
                        disabled={option.disabled}
                        onMouseMove={() => !option.disabled && setCursor(option.value)}
                        onClick={() => choose(option)}
                        className={cx(
                          "flex w-full items-center gap-2 px-3 py-1.5 text-left text-small focus-visible:outline-none",
                          option === active && "bg-[var(--color-selected)]",
                          option.value === value ? "font-medium text-fg" : "text-fg",
                          option.disabled && "cursor-not-allowed text-faint",
                        )}
                      >
                        <span className="w-3 shrink-0">
                          {option.value === value ? (
                            <Check size={12} weight="bold" aria-hidden />
                          ) : null}
                        </span>
                        <span className="min-w-0 flex-1 truncate">{option.label}</span>
                      </button>
                    ))}
                  </div>
                ))
              )}
          </div>
          {footer ? (
            <div className="border-t border-line bg-surface px-2.5 py-2">{footer}</div>
          ) : null}
        </Popover.Content>
      </Popover.Portal>
    </Popover.Root>
  );
}
