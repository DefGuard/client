import './style.scss';

export const UpdateProgressPage = () => {
  return (
    <main id="update-progress-page" data-tauri-drag-region>
      <div className="header" data-tauri-drag-region>
        <p className="title">Update in progress</p>
        <p className="subtitle">Keeping your security up to date.</p>
      </div>
      {/* TODO(rive): replace the placeholder with the looping Rive animation from design */}
      <div className="animation" data-tauri-drag-region></div>
      <p className="footer" data-tauri-drag-region>
        Once the update is complete, Defguard will launch automatically.
      </p>
    </main>
  );
};
