/**
 * An inward normal field for the curved edge of a rounded rectangle. Red and
 * green encode the horizontal and vertical sampling offsets of feDisplacementMap.
 * The flat center stays neutral. The map contains no screen or user data.
 */
function normals(width: number, height: number, radius: number, bevel: number) {
  const canvas = document.createElement('canvas');
  canvas.width = width;
  canvas.height = height;
  const ctx = canvas.getContext('2d');
  if (!ctx) return undefined;
  const pixels = ctx.createImageData(width, height);
  for (let y = 0; y < height; y++) {
    for (let x = 0; x < width; x++) {
      const dx = Math.max(radius, Math.min(x, width - 1 - radius)) - x;
      const dy = Math.max(radius, Math.min(y, height - 1 - radius)) - y;
      const length = Math.hypot(dx, dy);
      const distance = Math.max(0, radius - length);
      const bend = length ? Math.max(0, 1 - distance / bevel) ** 2 / length : 0;
      const i = (y * width + x) * 4;
      pixels.data[i] = 127.5 * (1 + dx * bend);
      pixels.data[i + 1] = 127.5 * (1 + dy * bend);
      pixels.data[i + 3] = 255;
    }
  }
  ctx.putImageData(pixels, 0, 0);
  return canvas.toDataURL();
}

// Reuse fixed profiles across the window, including during live resize.
const profiles = [
  { id: 'control', map: normals(88, 36, 18, 6), scale: 13 },
  { id: 'input', map: normals(480, 44, 21, 7), scale: 18 },
  { id: 'popover', map: normals(280, 260, 20, 9), scale: 24 },
];

/** Refract only the backdrop of floating controls, never the text or hit area. */
export function GlassFilters() {
  return <svg width="0" height="0" aria-hidden="true" className="glass-filters">
    <defs>
      {profiles.map(({ id, map, scale }) => <filter key={id} id={'glass-' + id}
        x="0" y="0" width="100%" height="100%" colorInterpolationFilters="sRGB">
        {map && <>
          {/* Omitting width and height sizes the map to the filter region, not the zero-size SVG viewport. */}
          <feImage href={map} preserveAspectRatio="none" result="normals" />
          <feDisplacementMap in="SourceGraphic" in2="normals" scale={scale} xChannelSelector="R" yChannelSelector="G" />
        </>}
      </filter>)}
    </defs>
  </svg>;
}
