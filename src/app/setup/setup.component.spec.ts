import { Router } from '@angular/router';
import { NgbModal, NgbModalRef } from '@ng-bootstrap/ng-bootstrap';
import { clearMocks, mockIPC } from '@tauri-apps/api/mocks';
import { ToastrService } from 'ngx-toastr';
import { CategorySelectionComponent } from '../category-selection/category-selection.component';
import { ErrorService } from '../error.service';
import { MemoryService } from '../memory.service';
import { SourceType } from '../models/sourceType';
import { ConfirmModalComponent } from './confirm-modal/confirm-modal.component';
import { SetupComponent } from './setup.component';

describe('Xtream setup', () => {
  const server = 'http://example.test:80';
  const diagnostic = 'Xtream (Authentifizierung): HTTP 403';
  let component: SetupComponent;
  let modal: jasmine.SpyObj<NgbModal>;

  beforeEach(() => {
    modal = jasmine.createSpyObj<NgbModal>('modal', ['open']);
    const router = jasmine.createSpyObj<Router>('router', ['navigateByUrl']);
    const toastr = jasmine.createSpyObj<ToastrService>('toastr', ['success']);
    const errors = jasmine.createSpyObj<ErrorService>('errors', ['handleError']);
    component = new SetupComponent(router, toastr, modal, {} as MemoryService, errors, modal);
    component.source = { source_type: SourceType.Xtream, url: ` ${server} ` };
  });

  afterEach(clearMocks);

  it('checks a root URL natively and opens category analysis directly on success', async () => {
    const ipc = jasmine.createSpy('ipc');
    mockIPC(ipc);
    const ref = { componentInstance: {}, result: Promise.resolve(component.source) };
    modal.open.and.returnValue(ref as NgbModalRef);
    await component.analyzeCategories();
    expect(ipc).toHaveBeenCalledOnceWith('check_xtream_auth', { source: component.source });
    expect(component.source.url).toBe(server);
    expect(modal.open).toHaveBeenCalledTimes(1);
    expect(modal.open.calls.first().args[0]).toBe(CategorySelectionComponent);
    expect(component.loading).toBeFalse();
  });

  it('can import after an inconclusive authentication response', async () => {
    const commands: string[] = [];
    mockIPC(command => {
      commands.push(command);
      if (command === 'check_xtream_auth') throw diagnostic;
    });
    const ref = { componentInstance: { diagnostic: '' }, result: Promise.resolve('ignore') };
    modal.open.and.returnValue(ref as NgbModalRef);
    await component.getXtream();
    expect(modal.open.calls.first().args[0]).toBe(ConfirmModalComponent);
    expect(ref.componentInstance.diagnostic).toBe(diagnostic);
    expect(commands).toEqual(['check_xtream_auth', 'get_xtream']);
    expect(component.loading).toBeFalse();
  });

  it('returns to the form when the user dismisses a failed check', async () => {
    const commands: string[] = [];
    mockIPC(command => { commands.push(command); throw diagnostic; });
    modal.open.and.callFake(() => ({ componentInstance: {}, result: Promise.reject() }) as NgbModalRef);
    await component.getXtream();
    expect(commands).toEqual(['check_xtream_auth']);
    expect(component.loading).toBeFalse();
  });
});
