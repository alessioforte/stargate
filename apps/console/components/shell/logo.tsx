interface Props {
  size?: number;
}

const Logo: React.FC<Props> = ({ size = 28 }) => (
  <svg
    xmlns="http://www.w3.org/2000/svg"
    viewBox="0 0 64 64"
    width={size}
    height={size}
    aria-hidden="true"
  >
    <path
      d="M32 9l5.9 16.1L54 31.7l-16.1 6.4L32 55l-5.9-16.9L10 31.7l16.1-6.6L32 9zM32 26.5a5.5 5.5 0 1 0 0 11a5.5 5.5 0 1 0 0-11z"
      fill="var(--app-brand-mark, #e3a008)"
      fillRule="evenodd"
    />
  </svg>
);

export default Logo;
