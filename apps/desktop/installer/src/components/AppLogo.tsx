import type { FC } from 'react';

interface AppLogoProps {
  className?: string;
}

/**
 * Official U-PoW brand emblem (matches apps/brand/upow.svg).
 * Inline SVG stays crisp at every Windows DPI scale without external loads.
 */
export const AppLogo: FC<AppLogoProps> = ({ className = 'w-6 h-6' }) => {
  return (
    <svg
      xmlns="http://www.w3.org/2000/svg"
      viewBox="0 0 256 256"
      className={className}
      aria-hidden="true"
    >
      <circle cx="128" cy="128" r="128" fill="#ffb38b" />
      <path
        d="M78 76v55a50 50 0 0 0 100 0V76"
        stroke="#392018"
        strokeWidth="25"
        strokeLinecap="round"
        fill="none"
      />
      <path d="M128 88l15 15-15 15-15-15z" fill="#392018" />
    </svg>
  );
};
