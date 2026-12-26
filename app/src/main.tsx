import "@fontsource-variable/geist";
import "@fontsource-variable/geist-mono";
import "./index.css";

import React from "react";
import ReactDOM from "react-dom/client";
import App from "./App-SplitView";
import { ThemeProvider, useTheme } from "./contexts/ThemeContext";
import { SidebarProvider } from "./contexts/SidebarContext";
import { SearchModelsProvider } from "./features/setup/SearchModelsContext";
import { RuntimeSetupProvider } from "./features/setup/RuntimeSetupContext";
import ErrorBoundary from "./components/ErrorBoundary";
import { StoreNoticeToasts } from "./components/StoreNoticeToasts";
import { Toaster } from "sonner";
import { MotionConfig } from "framer-motion";
import { initErrorReporting } from "./lib/errorReporting";
import { markStartup } from "./lib/startupTiming";
import { keepsNativeContextMenu, selectionHasText } from "./lib/contextMenu";

markStartup("modules-evaluated");

// Pages of windows of their own: the main window does not read them.
const PrintView = React.lazy(() => import("./features/print/PrintView"));
const DockView = React.lazy(() => import("./features/dock/DockView"));

initErrorReporting();

// The webview's page menu (Reload, Back, Save as, Print) is turned off: Reload
// would drop unsent drafts and running answers. Its selection menu (Copy) and
// text fields' menus stay (see lib/contextMenu).
document.addEventListener("contextmenu", (e) => {
  const target = e.target instanceof Element ? e.target : null;
  if (!keepsNativeContextMenu(target, selectionHasText(window.getSelection()))) e.preventDefault();
});

const path = window.location.pathname;

function ThemedToaster() {
  const { theme, colors } = useTheme();
  return (
    <Toaster
      theme={theme}
      position="bottom-right"
      expand={false}
      richColors
      closeButton
      toastOptions={{
        style: {
          borderRadius: '10px',
          fontSize: '12px',
          padding: '12px 16px',
          boxShadow: theme === 'dark'
            ? '0 8px 24px rgba(0,0,0,0.4)'
            : '0 8px 24px rgba(0,0,0,0.12)',
          backgroundColor: colors.cardBg,
          color: colors.text,
          border: `1px solid ${colors.border}`,
        },
        className: 'shodh-toast',
      }}
      gap={8}
      visibleToasts={4}
      duration={3500}
      offset={16}
    />
  );
}

const root = ReactDOM.createRoot(document.getElementById("root") as HTMLElement);

if (path === '/print-view') {
  // A print window (PDF export): always light, no app shell.
  root.render(
    <React.StrictMode>
      <ErrorBoundary>
        <ThemeProvider forced="light">
          <React.Suspense fallback={null}>
            <PrintView />
          </React.Suspense>
        </ThemeProvider>
      </ErrorBoundary>
    </React.StrictMode>,
  );
} else if (path === '/dock-view') {
  // The floating chat over the embedded Artifacts preview (dock_layer.rs): its own theme
  // (from main's snapshot), no app shell.
  root.render(
    <React.StrictMode>
      <ErrorBoundary>
        <React.Suspense fallback={null}>
          <DockView />
        </React.Suspense>
      </ErrorBoundary>
    </React.StrictMode>,
  );
} else {
  root.render(
    <React.StrictMode>
      {/* Every framer-motion animation follows prefers-reduced-motion. */}
      <MotionConfig reducedMotion="user">
        <ErrorBoundary>
          <ThemeProvider>
            <SidebarProvider>
              <SearchModelsProvider>
                <RuntimeSetupProvider>
                  <App />
                </RuntimeSetupProvider>
              </SearchModelsProvider>
              <ThemedToaster />
              <StoreNoticeToasts />
            </SidebarProvider>
          </ThemeProvider>
        </ErrorBoundary>
      </MotionConfig>
    </React.StrictMode>,
  );
}
