import { RankArt } from "../../components/hero-art";
import { CapabilityPage } from "./shared";

export default function RerankCapability() {
  return (
    <CapabilityPage
      capability="rerank"
      title="Rerank"
      endpoint="POST /v1/rerank"
      summary="Sort documents by how well they answer a question."
      tone="amber"
      art={<RankArt />}
    />
  );
}
