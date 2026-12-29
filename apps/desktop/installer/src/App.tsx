import { useState } from 'react';
import { InstallerApi } from '@tauri-custom-installer/client';
import { useInstaller } from '@tauri-custom-installer/client/react';
import { CompletedStep } from './components/CompletedStep';
import { DestinationStep } from './components/DestinationStep';
import { InstallingStep } from './components/InstallingStep';
import { LicenseStep } from './components/LicenseStep';
import { OptionsStep } from './components/OptionsStep';
import { RunningWarningStep } from './components/RunningWarningStep';
import { TitleBar } from './components/TitleBar';
import { UninstallView } from './components/UninstallView';
import { WelcomeStep } from './components/WelcomeStep';
import installerConfig from './installer.config.json';

const APP_NAME = installerConfig.appName;
const APP_ID = installerConfig.appId;
const APP_VERSION = installerConfig.appVersion;
const PUBLISHER = installerConfig.publisher;
const EXECUTABLE_NAME = installerConfig.executableName;
const REQUIRED_BYTES = installerConfig.requiredBytes;

export function App() {
  const {
    step,
    setStep,
    action,
    systemInfo,
    isUninstallMode,
    manifest,
    installPath,
    setInstallPath,
    browseInstallPath,
    installScope,
    setInstallScope,
    createDesktopShortcut,
    setCreateDesktopShortcut,
    createStartMenuShortcut,
    setCreateStartMenuShortcut,
    autoLaunchOnStartup,
    setAutoLaunchOnStartup,
    launchAfterInstall,
    setLaunchAfterInstall,
    licenseAccepted,
    setLicenseAccepted,
    runningProcesses,
    validation,
    progress,
    errorMessage,
    structuredError,
    startInstall,
    cancelInstall,
    terminateRunningAndInstall,
    launchApp,
    minimize,
    exit,
  } = useInstaller({
    appName: APP_NAME,
    appId: APP_ID,
    appVersion: APP_VERSION,
    publisher: PUBLISHER,
    executableName: EXECUTABLE_NAME,
    requiredBytes: REQUIRED_BYTES,
  });

  const [optionsPage, setOptionsPage] = useState<'destination' | 'ready'>('destination');

  const resolvedName = manifest?.appName || APP_NAME;
  const resolvedVersion = manifest?.version || APP_VERSION;
  const resolvedPublisher = manifest?.publisher || PUBLISHER;
  const resolvedRequiredBytes = manifest?.uncompressedSizeBytes || REQUIRED_BYTES;

  return (
    <div className="upow-installer-shell">
      <TitleBar
        version={resolvedVersion}
        step={step}
        optionsPage={optionsPage}
        isUninstallMode={isUninstallMode}
        onMinimize={minimize}
        onClose={exit}
      />

      <main className="flex-1 min-h-0 flex flex-col overflow-hidden" role="main">
        {isUninstallMode ? (
          <UninstallView
            appName={resolvedName}
            appId={manifest?.appId || APP_ID}
            executableName={manifest?.executableName || EXECUTABLE_NAME}
            installDir={installPath}
          />
        ) : (
          <>
            {step === 'welcome' && (
              <WelcomeStep
                appVersion={resolvedVersion}
                requiredBytes={resolvedRequiredBytes}
                action={action}
                existingVersion={systemInfo?.existing_version}
                onCancel={() => void exit()}
                onNext={() => setStep('license')}
              />
            )}

            {step === 'license' && (
              <LicenseStep
                appName={resolvedName}
                appVersion={resolvedVersion}
                publisher={resolvedPublisher}
                licenseText={manifest?.licenseText}
                licenseAccepted={licenseAccepted}
                setLicenseAccepted={setLicenseAccepted}
                onCancel={() => void exit()}
                onBack={() => setStep('welcome')}
                onNext={() => {
                  setOptionsPage('destination');
                  setStep('options');
                }}
              />
            )}

            {step === 'options' && optionsPage === 'destination' && (
              <DestinationStep
                installPath={installPath}
                setInstallPath={(p) => void setInstallPath(p)}
                onBrowse={() => void browseInstallPath()}
                installScope={installScope}
                canChooseScope={manifest?.installMode === 'both'}
                onScopeChange={(scope) => void setInstallScope(scope)}
                validation={validation}
                requiredBytes={resolvedRequiredBytes}
                createDesktopShortcut={createDesktopShortcut}
                setCreateDesktopShortcut={setCreateDesktopShortcut}
                createStartMenuShortcut={createStartMenuShortcut}
                setCreateStartMenuShortcut={setCreateStartMenuShortcut}
                autoLaunchOnStartup={autoLaunchOnStartup}
                setAutoLaunchOnStartup={setAutoLaunchOnStartup}
                onCancel={() => void exit()}
                onBack={() => setStep('license')}
                onNext={() => setOptionsPage('ready')}
              />
            )}

            {step === 'options' && optionsPage === 'ready' && (
              <OptionsStep
                installPath={installPath}
                requiredBytes={resolvedRequiredBytes}
                action={action}
                createDesktopShortcut={createDesktopShortcut}
                createStartMenuShortcut={createStartMenuShortcut}
                autoLaunchOnStartup={autoLaunchOnStartup}
                onCancel={() => void exit()}
                onBack={() => setOptionsPage('destination')}
                onInstall={() => void startInstall()}
              />
            )}

            {step === 'running_warning' && (
              <RunningWarningStep
                appName={resolvedName}
                processNames={runningProcesses.process_names}
                onTerminateAndContinue={() => void terminateRunningAndInstall()}
                onBack={() => {
                  setOptionsPage('ready');
                  setStep('options');
                }}
                onCancel={() => void exit()}
              />
            )}

            {step === 'installing' && (
              <InstallingStep
                requiredBytes={resolvedRequiredBytes}
                progress={progress}
                onCancel={() => void cancelInstall()}
              />
            )}

            {step === 'completed' && (
              <CompletedStep
                appVersion={resolvedVersion}
                installPath={installPath}
                launchAfterInstall={launchAfterInstall}
                setLaunchAfterInstall={setLaunchAfterInstall}
                onFinish={launchAfterInstall ? () => void launchApp() : () => void exit()}
              />
            )}

            {(step === 'error' || step === 'cancelled') && (
              <div className="flex-1 min-h-0 flex flex-col h-full" role="alert">
                <div className="flex-1 min-h-0 p-6 flex flex-col justify-center space-y-3">
                  <div className="a-band border border-[#5c2d27] p-5 space-y-2">
                    <div className="mono text-[10px] uppercase tracking-[0.12em] a-danger font-semibold">
                      {structuredError?.code || (step === 'cancelled' ? 'CANCELLED' : 'ERROR')}
                    </div>
                    <h2 className="text-[19px] font-bold tracking-[-0.02em] m-0 a-ink">
                      {step === 'cancelled' ? 'Installation Cancelled' : 'Installation Stopped'}
                    </h2>
                    <p className="text-[11.5px] mono a-danger m-0 leading-[1.58] break-words">
                      {errorMessage || 'Installation was safely rolled back.'}
                    </p>
                  </div>

                  {structuredError?.code === 'ELEVATION_REQUIRED' && (
                    <button
                      type="button"
                      onClick={async () => {
                        await InstallerApi.requestElevation();
                        await exit();
                      }}
                      className="w-full py-2 px-4 a-btn-secondary border-[#ffb38b] a-peach"
                    >
                      Restart as Administrator (UAC)
                    </button>
                  )}
                </div>

                <footer className="h-[54px] shrink-0 px-5 border-t a-border a-band flex items-center justify-between">
                  <button
                    type="button"
                    onClick={() => void exit()}
                    className="a-btn-ghost px-3 py-1.5"
                  >
                    Exit
                  </button>
                  <button
                    type="button"
                    onClick={() => {
                      setOptionsPage('ready');
                      setStep('options');
                    }}
                    className="a-btn-primary px-5 py-1.5"
                  >
                    Return to Setup
                  </button>
                </footer>
              </div>
            )}
          </>
        )}
      </main>
    </div>
  );
}

export default App;
