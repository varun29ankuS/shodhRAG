import React from 'react';
import { useTheme } from '../contexts/ThemeContext';
import { motion, AnimatePresence } from 'framer-motion';
import { Download, ExternalLink, X, Sparkles, RefreshCw } from 'lucide-react';
import { Button } from './ui/button';
import { openUrl } from '@tauri-apps/plugin-opener';
import { useUpdater } from '../hooks/useUpdater';
import { installNote, releasePageUrl } from '../lib/updates';
import { notify } from '../lib/notify';

export function UpdateNotification() {
  const { colors } = useTheme();
  const {
    updateAvailable,
    updateInfo,
    downloading,
    downloadProgress,
    downloadAndInstall,
    dismissUpdate,
  } = useUpdater();

  if (!updateAvailable || !updateInfo) return null;
  // The download is complete: the update is being verified and installed, and the app restarts.
  const installing = downloading && downloadProgress === 100;
  const installsItself = updateInfo.install === 'itself';
  const openRelease = () => {
    openUrl(releasePageUrl(updateInfo.version)).then(dismissUpdate, err =>
      notify.error('The download page could not be opened', { description: String(err) }),
    );
  };

  return (
    <AnimatePresence>
      <motion.div
        initial={{ opacity: 0, y: -20 }}
        animate={{ opacity: 1, y: 0 }}
        exit={{ opacity: 0, y: -20 }}
        className="fixed top-4 end-4 z-50 w-96"
      >
        <div
          className="rounded-xl shadow-2xl border-2 overflow-hidden"
          style={{
            background: colors.bg,
            borderColor: colors.primary,
          }}
        >
          {/* Header */}
          <div
            className="p-4 flex items-center justify-between"
            style={{ background: `${colors.primary}15` }}
          >
            <div className="flex items-center gap-3">
              <Sparkles className="w-6 h-6" style={{ color: colors.primary }} />
              <div>
                <h3 className="font-bold text-body" style={{ color: colors.text }}>
                  Update available
                </h3>
                <p className="text-caption" style={{ color: colors.textMuted }}>
                  Version {updateInfo.version}
                </p>
              </div>
            </div>
            <button
              type="button"
              onClick={dismissUpdate}
              aria-label="Later"
              title="Later"
              className="p-1 rounded hover:opacity-70 transition-all"
              disabled={downloading}
            >
              <X className="w-4 h-4" style={{ color: colors.textMuted }} />
            </button>
          </div>

          {/* Body */}
          <div className="p-4">
            {updateInfo.notes && (
              <div className="mb-4">
                <p className="text-caption font-medium mb-2" style={{ color: colors.textSecondary }}>
                  What's new:
                </p>
                <div
                  className="text-caption p-3 rounded-lg max-h-32 overflow-y-auto"
                  style={{
                    background: colors.bgSecondary,
                    color: colors.text,
                  }}
                >
                  {updateInfo.notes.split('\n').map((line, idx) => (
                    <p key={idx} className="mb-1">
                      {line}
                    </p>
                  ))}
                </div>
              </div>
            )}

            {/* Download Progress */}
            {downloading && (
              <div className="mb-4">
                <div className="flex items-center justify-between mb-2">
                  <span className="text-caption" style={{ color: colors.textMuted }}>
                    {installing ? 'Installing… Shodh closes and opens again by itself.' : 'Downloading…'}
                  </span>
                  {downloadProgress !== null && (
                    <span className="text-caption font-medium" style={{ color: colors.primary }}>
                      {downloadProgress}%
                    </span>
                  )}
                </div>
                <div
                  className="h-2 rounded-full overflow-hidden"
                  style={{ background: colors.bgTertiary }}
                >
                  <motion.div
                    className="h-full"
                    style={{ background: colors.primary }}
                    initial={{ width: 0 }}
                    animate={{ width: `${downloadProgress ?? 0}%` }}
                    transition={{ duration: 0.3 }}
                  />
                </div>
              </div>
            )}

            {/* Actions */}
            <div className="flex gap-2">
              <Button
                variant="outline"
                size="sm"
                onClick={dismissUpdate}
                disabled={downloading}
                className="flex-1"
              >
                Later
              </Button>
              <Button
                variant="default"
                size="sm"
                onClick={installsItself ? downloadAndInstall : openRelease}
                disabled={downloading}
                className="flex-1"
              >
                {downloading ? (
                  <>
                    <RefreshCw className="w-4 h-4 me-2 animate-spin motion-reduce:animate-none" />
                    {installing ? 'Installing…' : 'Downloading…'}
                  </>
                ) : installsItself ? (
                  <>
                    <Download className="w-4 h-4 me-2" />
                    Update now
                  </>
                ) : (
                  <>
                    <ExternalLink className="w-4 h-4 me-2" />
                    Download page
                  </>
                )}
              </Button>
            </div>

            {/* Info */}
            <div className="mt-3 pt-3 border-t" style={{ borderColor: colors.border }}>
              <p className="text-caption text-center" style={{ color: colors.textMuted }}>
                Current: {updateInfo.currentVersion} → New: {updateInfo.version}
              </p>
              {!downloading && (
                <p className="text-caption text-center mt-1" style={{ color: colors.textMuted }}>
                  {installNote(updateInfo.install)}
                </p>
              )}
            </div>
          </div>
        </div>
      </motion.div>
    </AnimatePresence>
  );
}
