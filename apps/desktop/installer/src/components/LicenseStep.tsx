import type { FC } from 'react';

interface LicenseStepProps {
  appName: string;
  appVersion: string;
  publisher: string;
  licenseText?: string | null;
  licenseAccepted: boolean;
  setLicenseAccepted: (val: boolean) => void;
  onCancel: () => void;
  onBack: () => void;
  onNext: () => void;
}

function buildDefaultLicense(appName: string, appVersion: string, publisher: string): string {
  return [
    `MIT License — ${appName} (Version ${appVersion})`,
    '',
    `Copyright (c) ${new Date().getFullYear()} ${publisher}`,
    '',
    'Permission is hereby granted, free of charge, to any person obtaining a copy',
    'of this software and associated documentation files (the "Software"), to deal',
    'in the Software without restriction, including without limitation the rights',
    'to use, copy, modify, merge, publish, distribute, sublicense, and/or sell',
    'copies of the Software, and to permit persons to whom the Software is',
    'furnished to do so, subject to the following conditions:',
    '',
    'The above copyright notice and this permission notice shall be included in',
    'all copies or substantial portions of the Software.',
    '',
    '1. Local Storage: Wallet files and local chain data remain on your computer',
    '   inside your user profile directory and are preserved across upgrades.',
    '2. Node Mode: Default configuration prepares a local Full Archival Node.',
    '3. Components: Package includes upow-desktop.exe, upow-cli.exe, Embedded',
    '   Desktop UI assets, and the standalone Uninstaller.',
    '',
    'THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR',
    'IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,',
    'FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE',
    'AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER',
    'LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING',
    'FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER',
    'DEALINGS IN THE SOFTWARE.',
  ].join('\n');
}

export const LicenseStep: FC<LicenseStepProps> = ({
  appName,
  appVersion,
  publisher,
  licenseText,
  licenseAccepted,
  setLicenseAccepted,
  onCancel,
  onBack,
  onNext,
}) => {
  const resolvedLicense =
    licenseText && licenseText.trim().length > 0
      ? licenseText
      : buildDefaultLicense(appName, appVersion, publisher);

  return (
    <div className="flex-1 min-h-0 flex flex-col h-full">
      <div className="flex-1 min-h-0 p-6 flex flex-col">
        <div className="flex items-baseline justify-between mb-3">
          <div>
            <div className="mono text-[10px] uppercase tracking-[0.12em] a-peach font-semibold">
              LICENSE AGREEMENT
            </div>
            <h2 className="text-[19px] font-bold tracking-[-0.02em] m-0 mt-0.5 a-ink">
              Open Source License Terms
            </h2>
          </div>
          <span className="mono text-[10px] px-2 py-0.5 border a-border a-band a-ink-soft">
            MIT · {new Date().getFullYear()}
          </span>
        </div>

        <pre
          className="a-scroll flex-1 min-h-0 m-0 p-3.5 text-[10.5px] leading-[1.55] mono border a-border a-inset text-[#d2c8bc] whitespace-pre-wrap select-text"
          tabIndex={0}
          aria-label="License agreement text"
        >
          {resolvedLicense}
        </pre>

        <label className="flex items-center gap-2.5 mt-3 text-[12px] a-ink cursor-pointer">
          <input
            type="checkbox"
            className="a-check"
            checked={licenseAccepted}
            onChange={(e) => setLicenseAccepted(e.target.checked)}
          />
          <span>I have read and accept the license terms.</span>
        </label>
      </div>

      <footer className="h-[54px] shrink-0 px-5 border-t a-border a-band flex items-center justify-between">
        <button type="button" onClick={onCancel} className="a-btn-ghost px-3 py-1.5">
          Cancel
        </button>
        <div className="flex items-center gap-2">
          <button type="button" onClick={onBack} className="a-btn-secondary px-4 py-1.5">
            &larr; Back
          </button>
          <button
            type="button"
            onClick={onNext}
            disabled={!licenseAccepted}
            className="a-btn-primary px-5 py-1.5"
          >
            Accept &amp; Continue
          </button>
        </div>
      </footer>
    </div>
  );
};
