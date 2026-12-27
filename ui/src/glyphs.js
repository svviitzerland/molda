// Plain drawings for things whose maker has no icon for them. The logo of the
// maker goes in the corner, so it is still clear whose it is.

const PATHS = {
  internet: '<circle cx="12" cy="12" r="8.5"/><path d="M3.5 12h17M12 3.5c5 5 5 12 0 17M12 3.5c-5 5-5 12 0 17"/>',
  dns: '<path d="M12 21V9M12 4v1"/><path d="M5 5h11l3 2.500-3 2.500H5zM19 12H8l-3 2.500 3 2.500h11z"/>',
  proxy: '<circle cx="5" cy="12" r="2"/><circle cx="19" cy="5" r="2"/><circle cx="19" cy="12" r="2"/><circle cx="19" cy="19" r="2"/><path d="M7 12h10M8 11l9-5.200M8 13l9 5.200"/>',
  server: '<rect x="4" y="4" width="16" height="6.500" rx="1.500"/><rect x="4" y="13.500" width="16" height="6.500" rx="1.500"/><path d="M7.500 7.250h.01M7.500 16.750h.01M11 7.250h5.500M11 16.750h5.500"/>',
  database: '<ellipse cx="12" cy="6" rx="7.500" ry="3"/><path d="M4.500 6v12c0 1.700 3.400 3 7.500 3s7.500-1.300 7.500-3V6M4.500 12c0 1.700 3.400 3 7.500 3s7.500-1.300 7.500-3"/>',
  storage: '<rect x="4" y="4" width="16" height="16" rx="3"/><circle cx="12" cy="11" r="4"/><path d="M12 11l2.500 5M7 17h1"/>',
  network: '<rect x="9.500" y="3.500" width="5" height="5" rx="1"/><rect x="3.500" y="15.500" width="5" height="5" rx="1"/><rect x="15.500" y="15.500" width="5" height="5" rx="1"/><path d="M12 8.500V12M6 15.500V12h12v3.500"/>',
  other: '<path d="M12 3l8 4.500v9L12 21l-8-4.500v-9zM4 7.500l8 4.500 8-4.500M12 12v9"/>',
};

export function glyph(kind, colour = '#3b4a5e') {
  const body = PATHS[kind] ?? PATHS.other;
  return `data:image/svg+xml,${encodeURIComponent(
    `<svg xmlns="http://www.w3.org/2000/svg" width="96" height="96" viewBox="0 0 24 24" fill="none" stroke="${colour}" stroke-width="1.500" stroke-linecap="round" stroke-linejoin="round">${body}</svg>`,
  )}`;
}

export const picture = (icon) => (icon ? `/assets/icons/${encodeURI(icon).replace(/[()+]/g, (c) => `%${c.charCodeAt(0).toString(16)}`)}.svg` : null);
