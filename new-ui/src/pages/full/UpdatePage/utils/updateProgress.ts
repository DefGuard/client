import type { UpdateState } from '../../../../shared/rust-api/types';

export type ActiveUpdateState = Extract<
  UpdateState,
  { stage: 'checking' | 'downloading' | 'verifying' | 'installing' }
>;

export type FailedUpdateState = Extract<UpdateState, { stage: 'failed' }>;

export const isActiveUpdate = (
  state: UpdateState | undefined,
): state is ActiveUpdateState => {
  return (
    state?.stage === 'checking' ||
    state?.stage === 'downloading' ||
    state?.stage === 'verifying' ||
    state?.stage === 'installing'
  );
};

export const progressLabel = (state: ActiveUpdateState): string => {
  switch (state.stage) {
    case 'checking':
      return 'Checking for updates';
    case 'downloading':
      return 'Downloading updates';
    case 'verifying':
      return 'Verifying the update';
    case 'installing':
      return 'Starting the installer';
  }
};

// null while the size or progress is unknown
export const progressValue = (state: ActiveUpdateState): number | null => {
  if (state.stage !== 'downloading' || state.total === null || state.total === 0) {
    return null;
  }
  return state.downloaded / state.total;
};

export const failureMessage = (state: FailedUpdateState): string => {
  return state.retryable ? 'Please try again.' : state.message;
};
