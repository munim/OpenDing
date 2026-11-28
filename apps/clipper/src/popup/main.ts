import { mountPopupController } from './controller';

void mountPopupController(document, {
  closePopup: () => {
    window.setTimeout(() => {
      window.close();
    }, 650);
  },
});
