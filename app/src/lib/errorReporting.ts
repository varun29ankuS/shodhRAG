const IS_PRODUCTION = import.meta.env.PROD;
const SENTRY_DSN = import.meta.env.VITE_SENTRY_DSN;

/**
 * The reporter, loaded only in a build that reports: every other one would read its
 * 270 KB before the window shows. Calls made while it loads wait for it, in order.
 */
const reporter = IS_PRODUCTION && SENTRY_DSN ? import('@sentry/react') : null;

function report(send: (sentry: typeof import('@sentry/react')) => void) {
  reporter?.then(send).catch(e => console.error('Error reporting failed:', e));
}

export function initErrorReporting() {
  if (!reporter) {
    console.log('Error reporting is off in this build');
    return;
  }

  report(Sentry => Sentry.init({
    dsn: SENTRY_DSN,
    environment: IS_PRODUCTION ? 'production' : 'development',
    integrations: [
      Sentry.browserTracingIntegration(),
      Sentry.replayIntegration({
        maskAllText: true,
        blockAllMedia: true,
      }),
    ],
    tracesSampleRate: 1.0,
    replaysSessionSampleRate: 0.1,
    replaysOnErrorSampleRate: 1.0,
  }));
}

export function captureError(error: Error, context?: Record<string, any>) {
  console.error('Error:', error, context);

  report(Sentry => Sentry.captureException(error, { extra: context }));
}

export function setUserContext(userId: string, email?: string) {
  report(Sentry => Sentry.setUser({ id: userId, email }));
}

export function addBreadcrumb(message: string, category: string, data?: Record<string, any>) {
  report(Sentry => Sentry.addBreadcrumb({ message, category, data, level: 'info' }));
}
