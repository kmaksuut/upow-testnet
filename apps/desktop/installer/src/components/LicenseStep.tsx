import { ArrowLeft, ArrowRight, Check, FileText } from 'lucide-react';
import type { FC } from 'react';

interface LicenseStepProps {
  appName: string;
  publisher: string;
  licenseText?: string | null;
  licenseAccepted: boolean;
  setLicenseAccepted: (val: boolean) => void;
  onBack: () => void;
  onNext: () => void;
}

function buildDefaultLicense(appName: string, publisher: string): string {
  return [
    `${appName} — Open-Source Dual License (MIT OR Apache-2.0)`,
    `Copyright (c) ${new Date().getFullYear()} ${publisher} & Contributors.`,
    '',
    '1. License Grant',
    'You may use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of this software under either the MIT License or the Apache License, Version 2.0, at your option.',
    '',
    '2. Transparency & Local Data',
    'This installer ships without UI obfuscation or telemetry. Your local encrypted wallets, keystores, address book, and blockchain database under %LOCALAPPDATA%\\upow-testnet-2 are preserved across upgrades and uninstalls.',
    '',
    '3. Warranty Disclaimer',
    'THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT.',
  ].join('\n');
}

export const LicenseStep: FC<LicenseStepProps> = ({
  appName,
  publisher,
  licenseText,
  licenseAccepted,
  setLicenseAccepted,
  onBack,
  onNext,
}) => {
  const resolvedLicense =
    licenseText && licenseText.trim().length > 0
      ? licenseText
      : buildDefaultLicense(appName, publisher);

  return (
    <div className="flex-1 flex flex-col justify-between px-6 py-4 h-full">
      <div className="space-y-3 my-auto">
        <div className="flex items-center justify-between">
          <div>
            <h2 className="text-base font-bold text-[#f2f1ed] flex items-center gap-2">
              <FileText size={16} className="text-[#ffb38b] shrink-0" />
              <span>License Agreement</span>
            </h2>
            <p className="text-[11px] text-[#a8afba] mt-0.5">
              Review and accept the MIT / Apache-2.0 license terms for {appName}.
            </p>
          </div>
          <span className="text-[10px] font-mono text-[#a8afba]">Step 2 / 4</span>
        </div>

        <div className="upow-card p-3">
          <div
            className="h-[164px] overflow-y-auto pr-2 font-mono text-[11px] text-[#d5d9e0] leading-relaxed whitespace-pre-wrap select-text"
            tabIndex={0}
            aria-label="License agreement text"
          >
            {resolvedLicense}
          </div>
        </div>

        <div className="upow-card px-3.5 py-2.5">
          <button
            type="button"
            role="checkbox"
            aria-checked={licenseAccepted}
            onClick={() => setLicenseAccepted(!licenseAccepted)}
            className="w-full flex items-center gap-2.5 text-left"
          >
            <span
              className={`w-4 h-4 rounded border flex items-center justify-center shrink-0 transition-colors ${
                licenseAccepted
                  ? 'bg-[#ffb38b] border-[#ffb38b] text-[#27150d]'
                  : 'bg-[#0e1013] border-[#363d49] text-transparent'
              }`}
            >
              <Check size={11} strokeWidth={3} />
            </span>
            <span className="text-xs font-medium text-[#f2f1ed]">
              I accept the MIT / Apache-2.0 license terms
            </span>
          </button>
        </div>
      </div>

      <div className="flex items-center justify-between pt-3.5 border-t border-[#1e222a]">
        <button
          type="button"
          onClick={onBack}
          className="upow-btn-secondary px-3.5 py-2 flex items-center gap-1.5"
        >
          <ArrowLeft size={13} />
          <span>Back</span>
        </button>

        <button
          type="button"
          onClick={onNext}
          disabled={!licenseAccepted}
          className="upow-btn-primary px-5 py-2 flex items-center gap-1.5"
        >
          <span>Next</span>
          <ArrowRight size={14} />
        </button>
      </div>
    </div>
  );
};
