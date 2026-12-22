import { PageHeader } from "../../components/ui";
import { useIsAdmin } from "../../lib/queries";
import { ContextDoctorCard } from "./context-doctor-card";
import { ContextEfficiencyCard } from "./context-efficiency-card";

export default function UsageContext() {
  const isAdmin = useIsAdmin();
  return (
    <>
      <PageHeader title="Usage" />
      <ContextEfficiencyCard isAdmin={isAdmin} />
      <ContextDoctorCard isAdmin={isAdmin} />
    </>
  );
}
