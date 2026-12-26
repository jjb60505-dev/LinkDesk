import { useId } from "react";

export function BrandLogo({ className = "h-10 w-10" }: { className?: string }) {
  const uid = useId().replace(/:/g, "");
  return (
    <svg
      viewBox="0 0 256 256"
      xmlns="http://www.w3.org/2000/svg"
      className={className}
      aria-hidden="true"
    >
      <defs>
        <linearGradient id={`${uid}-tile`} x1="16" y1="16" x2="240" y2="240" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stopColor="#FFFFFF" />
          <stop offset="100%" stopColor="#EEF2FA" />
        </linearGradient>
        <radialGradient id={`${uid}-halo`} cx="50%" cy="52%" r="45%">
          <stop offset="0%" stopColor="#38BDF8" stopOpacity="0.18" />
          <stop offset="60%" stopColor="#6366F1" stopOpacity="0.06" />
          <stop offset="100%" stopColor="#FFFFFF" stopOpacity="0" />
        </radialGradient>
        <linearGradient id={`${uid}-l`} x1="54" y1="64" x2="152" y2="162" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stopColor="#6366F1" />
          <stop offset="50%" stopColor="#0284C7" />
          <stop offset="100%" stopColor="#06B6D4" />
        </linearGradient>
        <linearGradient id={`${uid}-d`} x1="112" y1="90" x2="202" y2="188" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stopColor="#06B6D4" />
          <stop offset="50%" stopColor="#10B981" />
          <stop offset="100%" stopColor="#34D399" />
        </linearGradient>
        <filter id={`${uid}-sh`} x="-15%" y="-15%" width="130%" height="135%">
          <feDropShadow dx="0" dy="5" stdDeviation="5" floodColor="#1E3A8A" floodOpacity="0.16" />
        </filter>
        <mask id={`${uid}-gap`}>
          <rect x="0" y="0" width="256" height="256" fill="white" />
          <path d="M 104 135 L 158 135 L 144 169 L 104 169 Z" fill="black" />
        </mask>
      </defs>
      <path
        d="M 70 16 L 186 16 C 222 16 240 34 240 70 L 240 186 C 240 222 222 240 186 240 L 70 240 C 34 240 16 222 16 186 L 16 70 C 16 34 34 16 70 16 Z"
        fill={`url(#${uid}-tile)`}
      />
      <path
        d="M 70 16 L 186 16 C 222 16 240 34 240 70 L 240 186 C 240 222 222 240 186 240 L 70 240 C 34 240 16 222 16 186 L 16 70 C 16 34 34 16 70 16 Z"
        fill={`url(#${uid}-halo)`}
      />
      <path
        d="M 70 16 L 186 16 C 222 16 240 34 240 70 L 240 186 C 240 222 222 240 186 240 L 70 240 C 34 240 16 222 16 186 L 16 70 C 16 34 34 16 70 16 Z"
        fill="none"
        stroke="#CBD5E1"
        strokeWidth="3"
      />
      <g filter={`url(#${uid}-sh)`}>
        <path
          d="M 112 90 L 154 90 C 186 90 202 106 202 139 C 202 172 186 188 154 188 L 112 188 Z M 132 110 L 152 110 C 172 110 182 120 182 139 C 182 158 172 168 152 168 L 132 168 Z"
          fill={`url(#${uid}-d)`}
          fillRule="evenodd"
          mask={`url(#${uid}-gap)`}
        />
        <path
          d="M 54 64 L 74 64 L 74 142 L 148 142 L 148 162 L 54 162 Z"
          fill={`url(#${uid}-l)`}
        />
      </g>
    </svg>
  );
}
