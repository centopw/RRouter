import { Button } from "../atoms/Button";
import { useCopy } from "../atoms/useCopy";

export function CopyButton({
  value,
  label = "Copy",
  className,
  disabled,
}: {
  value: string;
  label?: string;
  className?: string;
  disabled?: boolean;
}) {
  const [copied, copy] = useCopy();
  const done = copied === value;
  return (
    <>
      <Button variant="quiet" disabled={disabled} onClick={() => copy(value)} className={className}>
        {done ? "Copied" : label}
      </Button>
      <span role="status" aria-live="polite" className="sr-only">
        {done ? "Copied to clipboard" : ""}
      </span>
    </>
  );
}
