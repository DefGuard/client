import { measureNaturalWidth, prepare } from '@chenglou/pretext';
import { useEffect, useState } from 'react';
import { isPresent } from '../../../../../../shared/utils/isPresent';

const percentLabels = Array.from({ length: 101 }, (_, percent) => `${percent}%`);

// null until the element's font has loaded and been measured
export const useWidestPercentWidth = (element: HTMLElement | null) => {
  const [width, setWidth] = useState<number | null>(null);

  useEffect(() => {
    if (!isPresent(element)) return;
    const { font } = getComputedStyle(element);
    let cancelled = false;

    void document.fonts.load(font, '0123456789%').then(() => {
      if (cancelled) return;
      const widths = percentLabels.map((label) =>
        measureNaturalWidth(prepare(label, font)),
      );
      setWidth(Math.ceil(Math.max(...widths)));
    });

    return () => {
      cancelled = true;
    };
  }, [element]);

  return width;
};
