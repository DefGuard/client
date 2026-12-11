import './style.scss';
import { Icon, IconKind } from '../../../../../shared/components/Icon';

export const UpToDate = () => {
  return (
    <div className="up-to-date">
      <div className="badge">
        <Icon icon={IconKind.Protection} size={20} />
      </div>
      <div className="text">
        <p className="title">You're up to date!</p>
        <p className="description">
          You're all set with the latest fixes, and security updates.
          <br />
          No action needed, enjoy using Defguard!
        </p>
      </div>
    </div>
  );
};
