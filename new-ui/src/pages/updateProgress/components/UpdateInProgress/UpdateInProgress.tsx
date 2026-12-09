import './style.scss';
import riveWasmUrl from '@rive-app/canvas/rive.wasm?url';
import { Alignment, Fit, Layout, RuntimeLoader, useRive } from '@rive-app/react-canvas';
import animationUrl from '../../assets/update_in_progress_anim.riv?url';

// bundled so the runtime isn't fetched from the unpkg CDN
RuntimeLoader.setWasmUrl(riveWasmUrl);

const animationLayout = new Layout({ fit: Fit.Contain, alignment: Alignment.Center });

export const UpdateInProgress = () => {
  const { RiveComponent } = useRive(
    {
      src: animationUrl,
      stateMachine: 'State Machine 1',
      layout: animationLayout,
      autoplay: true,
    },
    // canvas 2d aliases thin strokes when shrinking the 500px artboard, so supersample it
    { customDevicePixelRatio: window.devicePixelRatio * 2 },
  );

  return (
    <div className="update-in-progress" data-tauri-drag-region>
      <div className="header" data-tauri-drag-region>
        <p className="title" data-tauri-drag-region>
          Update in progress
        </p>
        <p className="subtitle" data-tauri-drag-region>
          Keeping your security up to date.
        </p>
      </div>
      <RiveComponent className="animation" aria-hidden data-tauri-drag-region />
      <p className="footer" data-tauri-drag-region>
        Once the update is complete,
        <br />
        Defguard will launch automatically.
      </p>
    </div>
  );
};
