import { CapabilityPage } from "./shared";

export default function RerankCapability() {
  return <CapabilityPage capability="rerank" title="Rerank" endpoint="POST /v1/rerank" />;
}
