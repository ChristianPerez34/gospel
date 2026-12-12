/**
 * Orbital thinking indicator shown during the pre-stream latency gap, before
 * the first block of a turn arrives. Purely ambient — it must never imply
 * real progress, so every element loops rather than filling.
 */
const ORBIT_PATH =
  "M2 22 C 24 4, 42 34, 66 18 S 106 6, 132 23 S 172 34, 202 16 S 246 5, 278 20 S 324 33, 354 15 S 402 6, 432 20 S 492 30, 558 14";

export function ThinkingIndicator() {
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
          <span className="thinking-indicator-ellipsis">
            <i />
            <i />
            <i />
          </span>
        </span>
        <svg
          className="thinking-orbit-sparkline"
          viewBox="0 0 560 36"
          preserveAspectRatio="none"
          aria-hidden="true"
          focusable="false"
        >
          <path
            className="thinking-orbit-path-base"
            pathLength={1}
            vectorEffect="non-scaling-stroke"
            d={ORBIT_PATH}
          />
          <path
            className="thinking-orbit-path-pulse"
            pathLength={1}
            vectorEffect="non-scaling-stroke"
            d={ORBIT_PATH}
          />
          <circle className="thinking-orbit-node thinking-orbit-node-a" cx="66" cy="18" r="2" />
          <circle className="thinking-orbit-node thinking-orbit-node-b" cx="202" cy="16" r="2" />
          <circle className="thinking-orbit-node thinking-orbit-node-c" cx="354" cy="15" r="2" />
          <circle className="thinking-orbit-node thinking-orbit-node-d" cx="492" cy="26" r="2" />
        </svg>
      </div>
    </div>
  );
}
