import type { FC } from 'react';
import { useUninstall } from '@tauri-custom-installer/client/react';

interface UninstallViewProps {
  appName: string;
  appId: string;
  executableName: string;
  installDir: string;
}

export const UninstallView: FC<UninstallViewProps> = ({
  appName,
  appId,
  executableName,
  installDir,
}) => {
  const {
    step,
    purgeUserData,
    setPurgeUserData,
    progress,
    errorMessage,
    startUninstall,
    terminateRunningAndUninstall,
    exit,
  } = useUninstall({
    appName,
    appId,
    executableName,
    installDir,
  });

  const percent = Math.min(100, Math.max(0, Math.round(progress.percent || 0)));

  return (
    <div className="flex-1 min-h-0 flex flex-col h-full">
      {step === 'confirm' && (
        <>
          <div className="flex-1 min-h-0 p-6 flex flex-col justify-between">
            <div>
              <div className="mono text-[10px] uppercase tracking-[0.12em] a-danger font-semibold">
                REMOVE APPLICATION
              </div>
              <h2 className="text-[20px] font-bold tracking-[-0.02em] m-0 mt-0.5 a-ink">
                Uninstall {appName}
              </h2>
              <p className="text-[12px] a-ink-soft mt-1 mb-4">
                This removes the installed program files and Windows shortcuts from the directory
                below.
              </p>

              <div className="border a-border a-inset px-4 py-3 space-y-2 text-[11.5px]">
                <div className="flex items-center justify-between gap-4">
                  <span className="a-ink-faint shrink-0">Install Folder</span>
                  <span className="mono a-ink truncate" title={installDir}>
                    {installDir}
                  </span>
                </div>
                <div className="border-t a-border" />
                <div className="flex items-start justify-between gap-4">
                  <span className="a-ink-faint shrink-0">Removing</span>
                  <span className="mono a-ink text-right">
                    upow-desktop.exe, upow-cli.exe, Embedded Desktop UI, Uninstaller, shortcuts
                  </span>
                </div>
              </div>
            </div>

            <div className="a-band border a-border p-4">
              <label className="flex items-start gap-2.5 text-[12px] a-ink cursor-pointer">
                <input
                  type="checkbox"
                  className="a-check mt-0.5"
                  checked={!purgeUserData}
                  onChange={(e) => setPurgeUserData(!e.target.checked)}
                />
                <span>
                  <strong className="block">
                    Keep wallet and chain data in <span className="mono">%LOCALAPPDATA%</span>
                  </strong>
                  <span className="text-[11px] a-ink-soft">
                    Recommended if you plan to reinstall or upgrade later.
                  </span>
                </span>
              </label>
            </div>
          </div>

          <footer className="h-[54px] shrink-0 px-5 border-t a-border a-band flex items-center justify-between">
            <button type="button" onClick={() => void exit()} className="a-btn-ghost px-3 py-1.5">
              Cancel
            </button>
            <button
              type="button"
              onClick={() => void startUninstall()}
              className="a-btn-danger px-5 py-1.5"
            >
              Uninstall
            </button>
          </footer>
        </>
      )}

      {step === 'running_warning' && (
        <>
          <div className="flex-1 min-h-0 p-6 flex flex-col justify-center">
            <div className="a-band border border-[#5c4320] p-5 space-y-2.5">
              <div className="mono text-[10px] uppercase tracking-[0.12em] font-semibold a-peach">
                APPLICATION RUNNING
              </div>
              <h2 className="text-[19px] font-bold tracking-[-0.02em] m-0 a-ink">
                {appName} is still running
              </h2>
              <p className="text-[12px] a-ink-soft m-0 leading-[1.58]">
                Close the running process to proceed cleanly with uninstallation.
              </p>
            </div>
          </div>

          <footer className="h-[54px] shrink-0 px-5 border-t a-border a-band flex items-center justify-between">
            <button type="button" onClick={() => void exit()} className="a-btn-ghost px-3 py-1.5">
              Cancel
            </button>
            <button
              type="button"
              onClick={() => void terminateRunningAndUninstall()}
              className="a-btn-danger px-5 py-1.5"
            >
              Close &amp; Uninstall
            </button>
          </footer>
        </>
      )}

      {step === 'uninstalling' && (
        <>
          <div className="flex-1 min-h-0 p-6 flex flex-col justify-center">
            <div className="mono text-[10px] uppercase tracking-[0.12em] a-danger font-semibold">
              UNINSTALLING
            </div>
            <h2 className="text-[20px] font-bold tracking-[-0.02em] m-0 mt-1 a-ink">
              Removing {appName}&hellip;
            </h2>
            <p className="text-[12px] a-ink-soft mt-1.5 mb-5">
              Deleting program binaries, shortcuts, and Windows startup entries.
            </p>
            <div className="w-full h-3 border a-border a-band">
              <div
                style={{
                  width: `${percent}%`,
                  height: '100%',
                  backgroundColor: '#d45547',
                  transition: 'width 140ms linear',
                }}
              />
            </div>
            <div className="flex items-center justify-between mono text-[11px] mt-2 a-ink-soft">
              <span>
                {percent < 60
                  ? 'Removing upow-desktop.exe and upow-cli.exe…'
                  : 'Removing shortcuts and startup entries…'}
              </span>
              <span className="tabular-nums a-ink">{percent}%</span>
            </div>
          </div>

          <footer className="h-[54px] shrink-0 px-5 border-t a-border a-band flex items-center justify-between">
            <button type="button" disabled className="a-btn-ghost px-3 py-1.5">
              Cancel
            </button>
            <button type="button" disabled className="a-btn-danger px-5 py-1.5">
              Uninstalling&hellip;
            </button>
          </footer>
        </>
      )}

      {step === 'completed' && (
        <>
          <div className="flex-1 min-h-0 p-6 flex flex-col justify-center">
            <div className="flex items-start gap-4">
              <div
                className="w-11 h-11 flex items-center justify-center shrink-0 text-[20px] font-bold"
                style={{ backgroundColor: '#ffb38b', color: '#27150d' }}
                aria-hidden="true"
              >
                &#10003;
              </div>
              <div>
                <div className="mono text-[10px] uppercase tracking-[0.12em] a-ink-faint font-semibold">
                  REMOVED
                </div>
                <h2 className="text-[22px] font-bold tracking-[-0.02em] m-0 mt-0.5 a-ink">
                  {appName} Has Been Uninstalled
                </h2>
                <p className="text-[12px] a-ink-soft mt-2 mb-0 max-w-[460px] leading-[1.58]">
                  {!purgeUserData ? (
                    <>
                      Application files and shortcuts were removed. Your wallet and chain data in{' '}
                      <span className="mono a-ink">%LOCALAPPDATA%</span> were preserved.
                    </>
                  ) : (
                    'Application files, shortcuts, and local wallet/chain data were removed from this computer.'
                  )}
                </p>
              </div>
            </div>
          </div>

          <footer className="h-[54px] shrink-0 px-5 border-t a-border a-band flex items-center justify-end">
            <button
              type="button"
              onClick={() => void exit()}
              className="a-btn-primary px-5 py-1.5"
            >
              Close
            </button>
          </footer>
        </>
      )}

      {step === 'error' && (
        <>
          <div className="flex-1 min-h-0 p-6 flex flex-col justify-center" role="alert">
            <div className="a-band border border-[#5c2d27] p-5 space-y-2">
              <div className="mono text-[10px] uppercase tracking-[0.12em] a-danger font-semibold">
                ERROR
              </div>
              <h2 className="text-[19px] font-bold tracking-[-0.02em] m-0 a-ink">
                Uninstall Failed
              </h2>
              <p className="text-[11.5px] mono a-danger m-0 break-words">{errorMessage}</p>
            </div>
          </div>

          <footer className="h-[54px] shrink-0 px-5 border-t a-border a-band flex items-center justify-end">
            <button
              type="button"
              onClick={() => void exit()}
              className="a-btn-secondary px-5 py-1.5"
            >
              Close
            </button>
          </footer>
        </>
      )}
    </div>
  );
};
