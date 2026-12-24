import { Badge } from "../../components/ui";
import type { Combo, ComboListing, ComboWithMembers } from "../../lib/api";

export function listingWarning(listing: ComboListing | null | undefined): string | null {
  const provider = listing?.provider?.trim() ?? "";
  if (provider === "") return null;
  if (listing?.state === "missing") return `No longer offered by ${provider}`;
  if (listing?.state === "custom_only") return `Not in ${provider}'s list`;
  return null;
}

export function listingsByRef(combo: Combo | null | undefined): Map<string, ComboListing> {
  const listings = new Map<string, ComboListing>();
  const members = (combo as ComboWithMembers | null | undefined)?.members;
  if (!Array.isArray(members)) return listings;
  for (const member of members) {
    if (member?.ref && member.listing) listings.set(member.ref, member.listing);
  }
  return listings;
}

export function ListingWarning({ listing }: { listing: ComboListing | null | undefined }) {
  const text = listingWarning(listing);
  if (text === null) return null;
  return <Badge tone="warn">{text}</Badge>;
}
