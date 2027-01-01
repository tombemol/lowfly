export interface BrandMarkProps {
  size?: number;
  className?: string;
  title?: string;
}

/** Crisp geometric LowFly low-altitude winged delta mark in signal orange. */
export function BrandMark({ size = 20, className, title }: BrandMarkProps) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill="none"
      className={className}
      role={title ? "img" : undefined}
      aria-label={title}
      aria-hidden={title ? undefined : true}
    >
      {title ? <title>{title}</title> : null}
      <path d="M2 10.6 22 4.5 10.4 12.6Z" fill="var(--lf-signal, #ff5b14)" />
      <path d="M11.6 13.5 22 4.5 15.4 19.5Z" fill="var(--lf-signal-press, #e84c08)" />
    </svg>
  );
}
