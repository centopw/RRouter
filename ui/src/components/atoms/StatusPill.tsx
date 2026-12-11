import { Badge, type BadgeSize } from "../atoms/Badge";

const STATUS_TEXT: Record<number, string> = {
  200: "OK",
  201: "Created",
  400: "Bad Request",
  401: "Unauthorized",
  402: "Payment Required",
  403: "Forbidden",
  404: "Not Found",
  408: "Timeout",
  413: "Payload Too Large",
  422: "Unprocessable",
  429: "Too Many Requests",
  499: "Client Closed",
  500: "Internal Error",
  502: "Bad Gateway",
  503: "Unavailable",
  504: "Gateway Timeout",
};

export function statusText(status: number): string {
  return STATUS_TEXT[status] ?? (status >= 500 ? "Server Error" : status >= 400 ? "Client Error" : "OK");
}

export function StatusPill({
  status,
  title,
  size = "sm",
  className,
}: {
  status: number;
  title?: string;
  size?: BadgeSize;
  className?: string;
}) {
  const ok = status >= 200 && status < 400;
  return (
    <Badge tone={ok ? "pos" : "neg"} size={size} shape="pill" title={title} className={className}>
      <span className="type-mono-sm num">
        {status} {statusText(status)}
      </span>
    </Badge>
  );
}
