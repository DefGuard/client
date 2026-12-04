export const clampProgress = (value: number | null): number | null => {
  if (value === null || Number.isNaN(value)) return null;
  return Math.min(Math.max(value, 0), 1);
};
