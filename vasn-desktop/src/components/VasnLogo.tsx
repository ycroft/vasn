export interface VasnLogoProps {
  size?: number;
  className?: string;
}

/**
 * Flat low-saturation VASN brand mark (Option A1):
 * Left arm = segmented binary bitstream tracks (#7A9BB8 / #6E9A96)
 * Right arm = continuous vectorized structure ribbons (#E8EDF2)
 * Unified into a single geometric 'V' on matte slate-navy (#232E3C).
 */
export function VasnLogo({ size = 24, className }: VasnLogoProps) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 1024 1024"
      fill="none"
      className={className}
      aria-hidden="true"
    >
      <rect width="1024" height="1024" rx="224" fill="#232E3C" />
      <polygon points="227.7,385.5 166.0,228.0 222.0,228.0 276.3,366.5" fill="#7A9BB8" />
      <polygon points="271.8,498.0 238.2,412.2 286.7,393.1 320.4,479.0" fill="#6E9A96" />
      <polygon points="346.0,687.4 282.2,524.6 330.8,505.6 394.6,668.4" fill="#7A9BB8" />
      <polygon points="398.0,820.0 356.5,714.1 405.0,695.0 426.0,748.6 398.0,820.0" fill="#6E9A96" />
      <polygon points="289.4,323.4 252.0,228.0 308.0,228.0 337.9,304.3" fill="#6E9A96" />
      <polygon points="348.4,331.0 377.4,405.0 328.8,424.0 299.8,350.0" fill="#6E9A96" />
      <polygon points="387.8,431.6 450.4,591.4 401.9,610.5 339.2,450.6" fill="#7A9BB8" />
      <polygon points="412.3,637.1 460.9,618.1 469.0,638.8 441.0,710.3" fill="#6E9A96" />
      <polygon points="409.0,409.2 338.0,228.0 394.0,228.0 457.6,390.2" fill="#7A9BB8" />
      <polygon points="468.0,416.8 498.2,493.8 449.6,512.8 419.4,435.8" fill="#6E9A96" />
      <polygon points="460.0,539.4 508.6,520.4 512.0,529.1 484.0,600.6" fill="#7A9BB8" />
      <polygon points="630.0,228.0 686.0,228.0 454.0,820.0 398.0,820.0" fill="#E8EDF2" />
      <polygon points="716.0,228.0 772.0,228.0 540.0,820.0 484.0,820.0" fill="#E8EDF2" />
      <polygon points="802.0,228.0 858.0,228.0 626.0,820.0 570.0,820.0" fill="#E8EDF2" />
    </svg>
  );
}
