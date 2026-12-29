import type { FC } from 'react';
import type { InstallAction } from '@tauri-custom-installer/client';

interface OptionsStepProps {
  installPath: string;
  requiredBytes: number;
  action?: InstallAction | string;
  createDesktopShortcut: boolean;
  createStartMenuShortcut: boolean;
  autoLaunchOnStartup: boolean;
  onCancel: () => void;
  onBack: () => void;
  onInstall: () => void;
}

export const OptionsStep: FC<OptionsStepProps> = ({
  installPath,
  requiredBytes,
  action = 'install',
  createDesktopShortcut,
  createStartMenuShortcut,
  autoLaunchOnStartup,
  onCancel,
  onBack,
  onInstall,
}) => {
  const requiredMb = (Math.max(1024 * 1024, requiredBytes) / (1024 * 1024)).toFixed(1);
  const shortcutsText =
    [
      createDesktopShortcut ? 'Desktop' : null,
      createStartMenuShortcut ? 'Start Menu' : null,
    ]
      .filter(Boolean)
      .join(', ') || 'None';

  const startupText = autoLaunchOnStartup ? 'Enabled — Launch with Windows' : 'Disabled';
  const ctaLabel =
    action === 'upgrade' ? 'Upgrade Now' : action === 'repair' ? 'Repair Now' : 'Install Now';

  const rows: Array<{ key: string; value: string; mono?: boolean; ok?: boolean }> = [
    { key: 'Destination', value: installPath, mono: true },
    { key: 'Network Profile', value: 'Full Archival Node' },
    {
      key: 'Components',
      value: 'upow-desktop.exe, upow-cli.exe, Embedded Desktop UI, Uninstaller',
      mono: true,
    },
    { key: 'Shortcuts', value: shortcutsText },
    { key: 'Windows Startup', value: startupText, ok: autoLaunchOnStartup },
    { key: 'Required Space', value: `${requiredMb} MB`, mono: true },
  ];

  return (
    <div className="flex-1 min-h-0 flex flex-col h-full">
      <div className="flex-1 min-h-0 p-6 flex flex-col justify-center">
        <div className="mb-4">
          <div className="mono text-[10px] uppercase tracking-[0.12em] a-peach font-semibold">
            SUMMARY
          </div>
          <h2 className="text-[19px] font-bold tracking-[-0.02em] m-0 mt-0.5 a-ink">
            Ready to Install
          </h2>
          <p className="text-[12px] a-ink-soft mt-1 m-0">
            Review your installation settings before copying files to disk.
          </p>
        </div>

        <div className="border a-border a-inset">
          {rows.map((row, idx) => (
            <div
              key={row.key}
              className={`flex items-start justify-between gap-4 px-4 py-2.5 text-[11.5px] ${
                idx > 0 ? 'border-t a-border' : ''
              }`}
            >
              <span className="a-ink-faint shrink-0">{row.key}</span>
              <span
                className={`${row.mono ? 'mono' : ''} font-medium text-right break-words ${
                  row.ok ? 'a-ok' : 'a-ink'
                }`}
              >
                {row.value}
              </span>
            </div>
          ))}
        </div>
      </div>

      <footer className="h-[54px] shrink-0 px-5 border-t a-border a-band flex items-center justify-between">
        <button type="button" onClick={onCancel} className="a-btn-ghost px-3 py-1.5">
          Cancel
        </button>
        <div className="flex items-center gap-2">
          <button type="button" onClick={onBack} className="a-btn-secondary px-4 py-1.5">
            &larr; Back
          </button>
          <button type="button" onClick={onInstall} className="a-btn-primary px-5 py-1.5">
            {ctaLabel}
          </button>
        </div>
      </footer>
    </div>
  );
};
