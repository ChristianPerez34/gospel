import { useId } from "react";

/**
 * Orbital thinking indicator shown during the pre-stream latency gap, before
 * the first block of a turn arrives. Purely ambient: every element loops
 * rather than filling so it never implies progress.
 */
const ORBIT_PATH =
  "M2 22 C 24 4, 42 34, 66 18 S 106 6, 132 23 S 172 34, 202 16 S 246 5, 278 20 S 324 33, 354 15 S 402 6, 432 20 S 492 30, 558 14";

export function ThinkingIndicator() {
  const uid = useId();
  const maskId = `thinking-orbit-mask-${uid}`;
  const gradientId = `thinking-orbit-pulse-${uid}`;

  return (
    <div
      className="thinking-indicator thinking-orbit"
      data-testid="thinking-indicator"
      role="status"
    >
      <span className="sr-only">Thinking...</span>
      <div className="thinking-orbit-system" aria-hidden="true">
        <span className="thinking-orbit-core" />
        <span className="thinking-orbit-ring thinking-orbit-ring-one" />
        <span className="thinking-orbit-ring thinking-orbit-ring-two" />
        <span className="thinking-orbit-ring thinking-orbit-ring-three" />
      </div>
      <div className="thinking-orbit-readout">
        <span className="thinking-indicator-label" aria-hidden="true">
          Thinking
        </span>
        <svg
          className="thinking-orbit-sparkline"
          viewBox="0 0 560 36"
          preserveAspectRatio="none"
          aria-hidden="true"
          focusable="false"
        >
          <defs>
            <linearGradient id={gradientId} x1="0%" y1="0%" x2="100%" y2="0%">
              <stop offset="0%" stopColor="currentColor" stopOpacity="0" />
              <stop offset="50%" stopColor="currentColor" stopOpacity="1" />
              <stop offset="100%" stopColor="currentColor" stopOpacity="0" />
            </linearGradient>
            <mask id={maskId} maskUnits="userSpaceOnUse" x="0" y="0" width="560" height="36">
              <path
                className="thinking-orbit-path-mask"
                vectorEffect="non-scaling-stroke"
                d={ORBIT_PATH}
              />
            </mask>
          </defs>
          <path
            className="thinking-orbit-path-base"
            pathLength={1}
            vectorEffect="non-scaling-stroke"
            d={ORBIT_PATH}
          />
          <g mask={`url(#${maskId})`}>
            <rect
              className="thinking-orbit-pulse-beam"
              x="0"
              y="0"
              width="120"
              height="36"
              fill={`url(#${gradientId})`}
            />
          </g>
          <circle className="thinking-orbit-node" cx="66" cy="18" r="2" />
          <circle className="thinking-orbit-node" cx="202" cy="16" r="2" />
          <circle className="thinking-orbit-node" cx="354" cy="15" r="2" />
          <circle className="thinking-orbit-node" cx="492" cy="26" r="2" />
        </svg>
      </div>
    </div>
  );
}
