import { CapabilityPage } from "./shared";

export default function SearchCapability() {
  return <CapabilityPage capability="search" title="Search" endpoint="POST /v1/search" />;
}
