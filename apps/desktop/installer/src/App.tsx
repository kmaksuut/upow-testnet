import { useState } from 'react';
import { ShieldAlert } from 'lucide-react';
import { InstallerApi } from '@tauri-custom-installer/client';
import { useInstaller } from '@tauri-custom-installer/client/react';
import { CompletedStep } from './components/CompletedStep';
import { DestinationStep } from './components/DestinationStep';
import { InstallingStep } from './components/InstallingStep';
import { LicenseStep } from './components/LicenseStep';
import { OptionsStep } from './components/OptionsStep';
import { RunningWarningStep } from './components/RunningWarningStep';
import { TitleBar } from './components/TitleBar';
import { StepIndicator } from './components/ui/StepIndicator';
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

  const titleSubtitle = isUninstallMode
    ? 'UNINSTALL'
    : step === 'welcome'
      ? 'WELCOME'
      : step === 'license'
        ? 'LICENSE'
        : step === 'options'
          ? optionsPage === 'destination'
            ? 'LOCATION'
            : 'READY'
          : step.toUpperCase();

  return (
    <div className="upow-installer-shell">
      <StepIndicator
        appName={resolvedName}
        version={resolvedVersion}
        action={action}
        step={step}
        optionsPage={optionsPage}
        isUninstallMode={isUninstallMode}
      />

      <div className="flex-1 flex flex-col min-w-0 h-full bg-[#0e1013]">
        <TitleBar
          title={isUninstallMode ? `${resolvedName} Uninstaller` : `${resolvedName} Setup`}
          subtitle={titleSubtitle}
          onMinimize={minimize}
          onClose={exit}
        />

        <main className="flex-1 flex flex-col overflow-hidden" role="main">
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
                  appName={resolvedName}
                  appVersion={resolvedVersion}
                  publisher={resolvedPublisher}
                  action={action}
                  existingVersion={systemInfo?.existing_version}
                  onCancel={() => void exit()}
                  onNext={() => setStep('license')}
                />
              )}

              {step === 'license' && (
                <LicenseStep
                  appName={resolvedName}
                  publisher={resolvedPublisher}
                  licenseText={manifest?.licenseText}
                  licenseAccepted={licenseAccepted}
                  setLicenseAccepted={setLicenseAccepted}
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
                  requiredBytes={manifest?.uncompressedSizeBytes || REQUIRED_BYTES}
                  onBack={() => setStep('license')}
                  onNext={() => setOptionsPage('ready')}
                />
              )}

              {step === 'options' && optionsPage === 'ready' && (
                <OptionsStep
                  appName={resolvedName}
                  installPath={installPath}
                  installScope={installScope}
                  requiredBytes={manifest?.uncompressedSizeBytes || REQUIRED_BYTES}
                  action={action}
                  createDesktopShortcut={createDesktopShortcut}
                  setCreateDesktopShortcut={setCreateDesktopShortcut}
                  createStartMenuShortcut={createStartMenuShortcut}
                  setCreateStartMenuShortcut={setCreateStartMenuShortcut}
                  autoLaunchOnStartup={autoLaunchOnStartup}
                  setAutoLaunchOnStartup={setAutoLaunchOnStartup}
                  onBack={() => setOptionsPage('destination')}
                  onInstall={() => void startInstall()}
                />
              )}

              {step === 'running_warning' && (
                <RunningWarningStep
                  appName={resolvedName}
                  processNames={runningProcesses.process_names}
                  onTerminateAndContinue={() => void terminateRunningAndInstall()}
                  onCancel={() => {
                    setOptionsPage('ready');
                    setStep('options');
                  }}
                />
              )}

              {step === 'installing' && (
                <InstallingStep
                  appName={resolvedName}
                  progress={progress}
                  onCancel={() => void cancelInstall()}
                />
              )}

              {step === 'completed' && (
                <CompletedStep
                  appName={resolvedName}
                  installPath={installPath}
                  launchAfterInstall={launchAfterInstall}
                  setLaunchAfterInstall={setLaunchAfterInstall}
                  onFinish={launchAfterInstall ? () => void launchApp() : () => void exit()}
                />
              )}

              {(step === 'error' || step === 'cancelled') && (
                <div
                  className="flex-1 flex flex-col justify-between px-6 py-5 h-full"
                  role="alert"
                >
                  <div className="my-auto space-y-3">
                    <div className="upow-card p-4 border-[#5c2e2a]">
                      <span className="inline-block px-2 py-0.5 rounded bg-[#2a1918] border border-[#5c2e2a] text-[#e37368] text-[10px] font-mono mb-2">
                        {structuredError?.code || (step === 'cancelled' ? 'CANCELLED' : 'ERROR')}
                      </span>
                      <h2 className="text-lg font-bold text-[#f2f1ed]">
                        {step === 'cancelled' ? 'Installation Cancelled' : 'Installation Stopped'}
                      </h2>
                      <p className="text-xs font-mono text-[#e37368] mt-1.5 leading-relaxed break-words">
                        {errorMessage || 'Installation was safely rolled back.'}
                      </p>
                    </div>
                  </div>

                  <div className="space-y-2 pt-3 border-t border-[#1e222a]">
                    {structuredError?.code === 'ELEVATION_REQUIRED' && (
                      <button
                        type="button"
                        onClick={async () => {
                          await InstallerApi.requestElevation();
                          await exit();
                        }}
                        className="w-full py-2 px-4 rounded-lg bg-[#e9b95a] text-[#231908] font-bold text-xs flex items-center justify-center gap-1.5"
                      >
                        <ShieldAlert size={13} />
                        <span>Restart as Administrator (UAC)</span>
                      </button>
                    )}
                    <div className="flex items-center justify-between gap-2">
                      <button
                        type="button"
                        onClick={() => {
                          setOptionsPage('ready');
                          setStep('options');
                        }}
                        className="flex-1 upow-btn-primary py-2 px-4"
                      >
                        Return to Setup
                      </button>
                      <button
                        type="button"
                        onClick={() => void exit()}
                        className="upow-btn-secondary py-2 px-4"
                      >
                        Exit
                      </button>
                    </div>
                  </div>
                </div>
              )}
            </>
          )}
        </main>
      </div>
    </div>
  );
}

export default App;
