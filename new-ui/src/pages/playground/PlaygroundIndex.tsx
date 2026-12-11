import './style.scss';
import { type ComponentType, useMemo, useState } from 'react';
import { Tabs } from '../../shared/components/Tabs/Tabs';
import { FullPage } from '../../shared/layouts/FullPage/FullPage';
import { PlaygroundTestFactorSelector } from './components/PlaygroundTestFactorSelector/PlaygroundTestFactorSelector';
import { PlaygroundTestLoaderSpinner } from './components/PlaygroundTestLoaderSpinner/PlaygroundTestLoaderSpinner';
import { PlaygroundTestMfaSelector } from './components/PlaygroundTestMfaSelector/PlaygroundTestMfaSelector';
import { PlaygroundTestSelectionItem } from './components/PlaygroundTestSelectionItem/PlaygroundTestSelectionItem';
import { PlaygroundTestSnackbar } from './components/PlaygroundTestSnackbar/PlaygroundTestSnackbar';
import { PlaygroundTestSnackbarElement } from './components/PlaygroundTestSnackbarElement/PlaygroundTestSnackbarElement';
import { PlaygroundTestUpdateProgressRow } from './components/PlaygroundTestUpdateProgressRow/PlaygroundTestUpdateProgressRow';
import { PlaygroundTestUpdateWindow } from './components/PlaygroundTestUpdateWindow/PlaygroundTestUpdateWindow';
import { PlaygroundTestWindowHeader } from './components/PlaygroundTestWindowHeader/PlaygroundTestWindowHeader';

type PlaygroundTab = {
  title: string;
  tests: ComponentType[];
};

const tabs: PlaygroundTab[] = [
  {
    title: 'General',
    tests: [
      PlaygroundTestMfaSelector,
      PlaygroundTestFactorSelector,
      PlaygroundTestSelectionItem,
      PlaygroundTestLoaderSpinner,
    ],
  },
  {
    title: 'Updates',
    tests: [
      PlaygroundTestWindowHeader,
      PlaygroundTestUpdateProgressRow,
      PlaygroundTestUpdateWindow,
    ],
  },
  {
    title: 'Snackbar',
    tests: [PlaygroundTestSnackbarElement, PlaygroundTestSnackbar],
  },
];

export const PlaygroundIndex = () => {
  const [activeTitle, setActiveTitle] = useState(tabs[0].title);

  const activeTests = useMemo(
    () => tabs.find((tab) => tab.title === activeTitle)?.tests ?? [],
    [activeTitle],
  );

  const tabItems = useMemo(
    () =>
      tabs.map((tab) => ({
        title: tab.title,
        active: tab.title === activeTitle,
        onClick: () => setActiveTitle(tab.title),
      })),
    [activeTitle],
  );

  return (
    <FullPage id="playground-index">
      <div id="playground-nav">
        <div className="track">
          <Tabs items={tabItems} />
        </div>
      </div>
      <div className="main-track">
        {activeTests.map((Test, index) => (
          <Test key={index} />
        ))}
      </div>
    </FullPage>
  );
};
