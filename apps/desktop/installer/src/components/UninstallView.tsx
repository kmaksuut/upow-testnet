import { AlertCircle, CheckCircle, Trash2 } from 'lucide-react';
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

  return (
    <div className="flex-1 flex flex-col justify-between px-6 py-5 h-full">
      {step === 'confirm' && (
        <>
          <div className="space-y-4 my-auto">
            <div className="upow-card p-4 border-[#4a2623]">
              <div className="w-10 h-10 rounded-lg bg-[#2a1918] border border-[#5c2e2a] flex items-center justify-center text-[#e37368] mb-3">
                <Trash2 size={20} />
              </div>
              <h2 className="text-lg font-bold text-[#f2f1ed]">Uninstall {appName}?</h2>
              <p className="text-xs text-[#a8afba] mt-1.5 leading-relaxed">
                Removes installed binaries, shortcuts, and Windows uninstall entries. Encrypted wallets and chain data under %LOCALAPPDATA%\upow-testnet-2 are preserved by default.
              </p>
            </div>

            <div className="upow-card px-3.5 py-2.5">
              <button
                type="button"
                role="switch"
                aria-checked={purgeUserData}
                onClick={() => setPurgeUserData(!purgeUserData)}
                className="w-full flex items-center justify-between text-left"
              >
                <span className="text-xs text-[#f2f1ed]">Delete application settings and cache</span>
                <span
                  className={`w-9 h-5 rounded-full p-0.5 transition-colors flex items-center ${
                    purgeUserData ? 'bg-[#e37368] justify-end' : 'bg-[#262b34] justify-start'
                  }`}
                >
                  <span
                    className={`w-4 h-4 rounded-full ${
                      purgeUserData ? 'bg-[#2a1918]' : 'bg-[#a8afba]'
                    }`}
                  />
                </span>
              </button>
            </div>
          </div>

          <div className="flex items-center justify-between pt-4 border-t border-[#1e222a]">
            <button type="button" onClick={() => exit()} className="upow-btn-secondary px-4 py-2">
              Cancel
            </button>
            <button
              type="button"
              onClick={() => void startUninstall()}
              className="upow-btn-danger px-5 py-2"
            >
              Uninstall Application
            </button>
          </div>
        </>
      )}

      {step === 'running_warning' && (
        <>
          <div className="my-auto space-y-3">
            <AlertCircle size={30} className="text-[#e9b95a]" />
            <h2 className="text-lg font-bold text-[#f2f1ed]">{appName} is still running</h2>
            <p className="text-xs text-[#a8afba]">
              Close the running process to proceed cleanly with uninstallation.
            </p>
          </div>
          <div className="flex items-center justify-between pt-4 border-t border-[#1e222a]">
            <button type="button" onClick={() => exit()} className="upow-btn-secondary px-4 py-2">
              Cancel
            </button>
            <button
              type="button"
              onClick={() => void terminateRunningAndUninstall()}
              className="upow-btn-danger px-5 py-2"
            >
              Close &amp; Uninstall
            </button>
          </div>
        </>
      )}

      {step === 'uninstalling' && (
        <div className="my-auto space-y-3">
          <h2 className="text-base font-bold text-[#f2f1ed]">Uninstalling {appName}...</h2>
          <div className="w-full h-2.5 rounded-full bg-[#1b1f26] border border-[#262b34] overflow-hidden">
            <div
              className="h-full rounded-full bg-[#e37368] transition-all duration-200"
              style={{ width: `${Math.round(progress.percent || 0)}%` }}
            />
          </div>
          <p className="text-xs text-[#a8afba] font-mono">{progress.message}</p>
        </div>
      )}

      {step === 'completed' && (
        <>
          <div className="my-auto space-y-3">
            <CheckCircle size={32} className="text-[#55c48c]" />
            <h2 className="text-lg font-bold text-[#f2f1ed]">Uninstallation Complete</h2>
            <p className="text-xs text-[#a8afba]">
              {appName} was removed cleanly from your computer.
            </p>
          </div>
          <div className="flex justify-end pt-4 border-t border-[#1e222a]">
            <button type="button" onClick={() => exit()} className="upow-btn-secondary px-5 py-2">
              Close
            </button>
          </div>
        </>
      )}

      {step === 'error' && (
        <>
          <div className="my-auto space-y-2" role="alert">
            <h2 className="text-lg font-bold text-[#e37368]">Uninstall Failed</h2>
            <p className="text-xs font-mono text-[#e37368] break-words">{errorMessage}</p>
          </div>
          <div className="flex justify-end pt-4 border-t border-[#1e222a]">
            <button type="button" onClick={() => exit()} className="upow-btn-secondary px-5 py-2">
              Close
            </button>
          </div>
        </>
      )}
    </div>
  );
};
