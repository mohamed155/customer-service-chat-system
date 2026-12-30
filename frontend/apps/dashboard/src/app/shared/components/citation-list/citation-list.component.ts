import { ChangeDetectionStrategy, Component, input, output } from '@angular/core';
import { RouterLink } from '@angular/router';
import { TuiIcon } from '@taiga-ui/core';
import { APP_PATHS } from '../../../core/router/app-paths';
import { Citation } from '../../../core/api/tenant-api.models';
import { ApiError } from '../../../core/api/api.models';
import { errorMessageKey } from '../../../core/errors/error-message';
import { ErrorReferenceComponent } from '../error-reference/error-reference.component';
import { TranslocoPipe } from '@jsverse/transloco';

@Component({
  selector: 'app-citation-list',
  imports: [ErrorReferenceComponent, RouterLink, TuiIcon, TranslocoPipe],
  templateUrl: './citation-list.component.html',
  styleUrl: './citation-list.component.scss',
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class CitationListComponent {
  readonly citations = input.required<readonly Citation[]>();
  readonly canDownload = input(false);
  readonly busyIds = input<ReadonlySet<string>>(new Set());
  readonly unavailableIds = input<ReadonlySet<string>>(new Set());
  readonly downloadErrors = input<ReadonlyMap<string, ApiError>>(new Map());
  readonly download = output<string>();
  protected readonly appPaths = APP_PATHS;
  protected readonly errorKey = errorMessageKey;
}
