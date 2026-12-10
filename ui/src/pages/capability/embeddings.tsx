import { CapabilityPage } from "./shared";

export default function EmbeddingsCapability() {
  return (
    <CapabilityPage
      capability="embeddings"
      title="Embeddings"
      endpoint="POST /v1/embeddings"
      eligibilityNote="These providers speak the OpenAI dialect. Check that your endpoint supports embeddings."
    />
  );
}
