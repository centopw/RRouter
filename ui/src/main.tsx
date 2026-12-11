import { StrictMode, Suspense } from "react";
import { createRoot } from "react-dom/client";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { RouterProvider } from "react-router-dom";
import { clearChunkReload, watchForNewBuild } from "./app/build-updates";
import { FatalBoundary, RouteLoading } from "./app/route-feedback";
import { router } from "./app/routes";
import { ToastProvider } from "./components/toast";
import "@fontsource-variable/mulish";
import "@fontsource-variable/instrument-sans";
import "@fontsource-variable/spline-sans-mono";
import "./index.css";

const queryClient = new QueryClient({
  defaultOptions: {
    queries: {
      retry: 1,
      refetchOnWindowFocus: false,
      staleTime: 5_000,
    },
  },
});

watchForNewBuild();

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <FatalBoundary>
      <QueryClientProvider client={queryClient}>
        <ToastProvider>
          <Suspense fallback={<RouteLoading />}><RouterProvider router={router} /></Suspense>
        </ToastProvider>
      </QueryClientProvider>
    </FatalBoundary>
  </StrictMode>,
);

setTimeout(clearChunkReload, 5_000);
