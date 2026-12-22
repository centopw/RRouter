import { VectorArt } from "../../components/hero-art";
import { CapabilityPage } from "./shared";

export default function EmbeddingsCapability() {
  return (
    <CapabilityPage
      capability="embeddings"
      title="Embeddings"
      endpoint="POST /v1/embeddings"
      summary="Turn text into numbers that your app can search and compare."
      tone="violet"
      art={<VectorArt />}
      eligibilityNote="Check that the provider you pick offers an embedding model"
    />
  );
}
