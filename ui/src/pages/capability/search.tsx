import { SearchArt } from "../../components/hero-art";
import { CapabilityPage } from "./shared";

export default function SearchCapability() {
  return (
    <CapabilityPage
      capability="search"
      title="Search"
      endpoint="POST /v1/search"
      summary="Give your app web results through the providers you already use."
      tone="cyan"
      art={<SearchArt />}
    />
  );
}
