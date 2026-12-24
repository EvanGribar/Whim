// Whim's mark: a "W" cut out of a dithered squircle.
const CELLS = ["#ff8a3d", "#ff7429", "#ff5c1a", "#f2470f"];
const W = ["1000001", "1000001", "1001001", "1010101", "0100010"];

export function Mark({ size = 20 }: { size?: number }) {
  const n = 11;
  return (
    <svg width={size} height={size} viewBox={`0 0 ${n} ${n}`} shapeRendering="crispEdges" aria-label="Whim">
      <clipPath id="squircle">
        <path d="M5.5 0C10 0 11 1 11 5.500S10 11 5.500 11 0 10 0 5.500 1 0 5.500 0Z" />
      </clipPath>
      <g clipPath="url(#squircle)" shapeRendering="geometricPrecision">
        <rect width={n} height={n} fill="#ff5c1a" />
        {Array.from({ length: n * n }, (_, i) => {
          const x = i % n;
          const y = Math.floor(i / n);
          const step = (x + y) / (2 * (n - 1)) + ((x * 3 + y * 5) % 7) / 28 - 0.1;
          return <rect key={i} x={x} y={y} width="1.02" height="1.02" fill={CELLS[Math.max(0, Math.min(3, Math.floor(step * 4)))]} />;
        })}
        {W.flatMap((row, y) =>
          [...row].map((c, x) => (c === "1" ? <rect key={`${x}-${y}`} x={x + 2} y={y + 3} width="1.02" height="1.02" fill="#fff" /> : null)),
        )}
      </g>
    </svg>
  );
}
