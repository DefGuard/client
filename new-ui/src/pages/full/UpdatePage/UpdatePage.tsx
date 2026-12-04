import './style.scss';
import { useQuery } from '@tanstack/react-query';
import { FullPage } from '../../../shared/layouts/FullPage/FullPage';
import { getLatestAppVersionQueryOptions } from '../../../shared/rust-api/query';
import { isPresent } from '../../../shared/utils/isPresent';
import { UpdateAvailable } from './components/UpdateAvailable/UpdateAvailable';
import { UpToDate } from './components/UpToDate/UpToDate';

export const UpdatePage = () => {
  const { data: latest, isPending } = useQuery(getLatestAppVersionQueryOptions);
  const available = isPresent(latest) && latest.update_available ? latest : null;

  return (
    <FullPage id="update-page-view" hideScrollContainer>
      {isPresent(available) && <UpdateAvailable info={available} />}
      {!isPresent(available) && !isPending && <UpToDate />}
    </FullPage>
  );
};
