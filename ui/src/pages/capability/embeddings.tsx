import { CapabilityPage } from "./shared";

/** Stored default for `POST /v1/embeddings`. */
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
