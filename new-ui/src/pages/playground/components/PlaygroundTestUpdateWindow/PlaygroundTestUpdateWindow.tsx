import './style.scss';
import { useState } from 'react';
import { UpdateFailed } from '../../../updateProgress/components/UpdateFailed/UpdateFailed';
import { UpdateInProgress } from '../../../updateProgress/components/UpdateInProgress/UpdateInProgress';
import { PlaygroundCard } from '../PlaygroundCard/PlaygroundCard';
import { PlaygroundGroup } from '../PlaygroundGroup/PlaygroundGroup';

export const PlaygroundTestUpdateWindow = () => {
  const [restarting, setRestarting] = useState(false);

  return (
    <PlaygroundCard className="wide">
      <div className="playground-test-update-window">
        <h3>Update window</h3>
        <div className="states">
          <PlaygroundGroup title="In progress">
            <div className="window">
              <UpdateInProgress />
            </div>
          </PlaygroundGroup>
          <PlaygroundGroup title="Failed">
            <div className="window">
              <UpdateFailed
                loading={restarting}
                onRestart={() => setRestarting((s) => !s)}
              />
            </div>
          </PlaygroundGroup>
        </div>
      </div>
    </PlaygroundCard>
  );
};
