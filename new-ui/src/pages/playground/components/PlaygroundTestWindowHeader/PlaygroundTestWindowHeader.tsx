import './style.scss';
import { useState } from 'react';
import { Toggle } from '../../../../shared/components/Toggle/Toggle';
import { WindowHeaderView } from '../../../../shared/components/WindowHeader/WindowHeader';
import { WindowHeaderUpdateButton } from '../../../../shared/components/WindowHeaderUpdateButton/WindowHeaderUpdateButton';
import { PlaygroundCard } from '../PlaygroundCard/PlaygroundCard';
import { PlaygroundGroup } from '../PlaygroundGroup/PlaygroundGroup';

const appVersion = '1.6.0';

export const PlaygroundTestWindowHeader = () => {
  const [updateAvailable, setUpdateAvailable] = useState(true);

  return (
    <PlaygroundCard className="wide">
      <div className="playground-test-window-header">
        <h3>WindowHeader</h3>
        <Toggle
          label="Update available"
          active={updateAvailable}
          onClick={() => {
            setUpdateAvailable((current) => !current);
          }}
        />
        <PlaygroundGroup title="Update button">
          <WindowHeaderUpdateButton onClick={() => {}} />
        </PlaygroundGroup>
        <PlaygroundGroup title="Compact (tray)">
          <div className="frame variant-compact">
            <WindowHeaderView
              variant="compact"
              appVersion={appVersion}
              updateAvailable={updateAvailable}
              onUpdate={() => {}}
            />
          </div>
        </PlaygroundGroup>
        <PlaygroundGroup title="Desktop (full view)">
          <div className="frame variant-desktop">
            <WindowHeaderView
              variant="desktop"
              appVersion={appVersion}
              updateAvailable={updateAvailable}
              onUpdate={() => {}}
            />
          </div>
        </PlaygroundGroup>
      </div>
    </PlaygroundCard>
  );
};
