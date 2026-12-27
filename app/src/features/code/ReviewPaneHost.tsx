import React, { Suspense, lazy, useState } from 'react';
import { useCodeReview } from './codeReviewHost';

// The code pane loads when something is first opened in it, not at start-up.
const ReviewPane = lazy(() => import('./ReviewPane').then(m => ({ default: m.ReviewPane })));

/** The code pane, from the first time it is opened; it stays mounted, so what was typed in it stays. */
export function ReviewPaneHost() {
  const pane = useCodeReview();
  const [opened, setOpened] = useState(false);
  if (!opened && (pane?.subject || pane?.design)) setOpened(true);
  if (!opened) return null;
  return (
    <Suspense fallback={null}>
      <ReviewPane />
    </Suspense>
  );
}
