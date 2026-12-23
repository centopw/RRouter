import { cx } from "../../lib/cx";

export function splitReference(
  reference: string | undefined,
  name: string,
): { prefix: string; name: string } {
  if (name === "") return { prefix: "", name: reference ?? "" };
  if (reference === undefined) return { prefix: "", name };
  if (!reference.endsWith(name)) return { prefix: "", name };
  return { prefix: reference.slice(0, reference.length - name.length), name };
}

export function ComboName({
  reference,
  name,
  className,
}: {
  reference?: string;
  name: string;
  className?: string;
}) {
  const parts = splitReference(reference, name);
  return (
    <span
      className={cx("inline-block max-w-full truncate align-bottom", className)}
      title={parts.prefix + parts.name}
    >
      {parts.prefix ? <span className="text-muted">{parts.prefix}</span> : null}
      {parts.name}
    </span>
  );
}
