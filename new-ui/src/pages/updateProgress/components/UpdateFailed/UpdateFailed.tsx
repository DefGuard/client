import './style.scss';
import { Button } from '../../../../shared/components/Button/Button';
import { ButtonVariant } from '../../../../shared/components/Button/types';
import { Icon } from '../../../../shared/components/Icon/Icon';
import { IconKind } from '../../../../shared/components/Icon/icon-types';

type Props = {
  onRestart: () => void;
  loading?: boolean;
};

export const UpdateFailed = ({ onRestart, loading = false }: Props) => {
  return (
    <div className="update-failed" data-tauri-drag-region>
      <div className="content" data-tauri-drag-region>
        <Icon icon={IconKind.WarningOutlined} />
        <div className="text" data-tauri-drag-region>
          <p className="title" data-tauri-drag-region>
            Software update failed.
          </p>
          <p className="description" data-tauri-drag-region>
            An unexpected error occurred, and the update process was interrupted. Please
            restart the application and try again.
          </p>
        </div>
      </div>
      <Button
        variant={ButtonVariant.Primary}
        text="Restart application"
        testId="update-restart-application"
        loading={loading}
        onClick={onRestart}
      />
    </div>
  );
};
