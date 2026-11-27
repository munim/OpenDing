<script lang="ts">
  import type { Project, Task } from '../../lib/engine/client';
  import Icon from '../../lib/icons/Icon.svelte';
  import ProgressPie from '../../lib/ui/ProgressPie.svelte';
  import { formatEffort, formatShortDate } from '../views/model';
  import { computeProjectHealth } from './actions';

  interface Props {
    project: Project;
    tasks: readonly Task[];
    todayIso: string;
    areaName?: string;
    onOpenProject?: (projectId: string) => void;
  }

  let { project, tasks, todayIso, areaName, onOpenProject }: Props = $props();

  const health = $derived(computeProjectHealth(project.id, tasks));
  const effortLabel = $derived(formatEffort(health.effortMinutes));

  const nextStepCopy = $derived.by(() => {
    if (health.nextTaskTitle) return health.nextTaskTitle;
    if (health.total > 0) return 'All steps completed';
    return 'Empty project — add first step';
  });

  const planBadge = $derived.by(() => {
    if (project.planning === 'someday') return { label: 'Someday', tone: 'muted' as const };
    if (
      typeof project.planning === 'object' &&
      project.planning !== null &&
      'scheduled' in project.planning
    ) {
      if (project.planning.scheduled <= todayIso) {
        return { label: '★ Today', tone: 'sun' as const };
      }
      return { label: formatShortDate(project.planning.scheduled), tone: 'accent' as const };
    }
    return null;
  });

  const isDeadlineOverdue = $derived(
    project.deadline !== null && project.deadline < todayIso,
  );
</script>

<button
  type="button"
  class="proj-health-card"
  class:is-someday={project.planning === 'someday'}
  data-testid={`proj-card-${project.id}`}
  onclick={() => onOpenProject?.(project.id)}
>
  <div class="proj-card-top">
    <ProgressPie
      value={health.ratio}
      size={20}
      label={`${project.title} ${health.percent}% complete`}
    />
    <span class="proj-card-title">{project.title}</span>
    <span class="proj-card-pct" data-testid={`proj-card-pct-${project.id}`}>
      {health.completed}/{health.total} · {health.percent}%
    </span>
  </div>

  <div class="proj-card-next" data-testid={`proj-card-next-${project.id}`}>
    <span class="next-prefix">↳ Next:</span>
    <span class="next-label">{nextStepCopy}</span>
  </div>

  <div class="proj-card-foot">
    {#if areaName}
      <span class="foot-item">
        <Icon name="folder" size={11.5} />
        <span>{areaName}</span>
      </span>
      <span class="foot-dot" aria-hidden="true">·</span>
    {/if}

    <span class="foot-item">{health.open} open</span>

    {#if effortLabel}
      <span class="foot-dot" aria-hidden="true">·</span>
      <span class="foot-item">~{effortLabel}</span>
    {/if}

    {#if planBadge}
      <span class="foot-dot" aria-hidden="true">·</span>
      <span class={`foot-badge tone-${planBadge.tone}`}>{planBadge.label}</span>
    {/if}

    {#if project.deadline}
      <span class="foot-dot" aria-hidden="true">·</span>
      <span class="foot-item" class:overdue={isDeadlineOverdue}>
        <Icon name="flag" size={11} />
        <span>{formatShortDate(project.deadline)}</span>
      </span>
    {/if}
  </div>
</button>

<style>
  .proj-health-card {
    display: flex;
    flex-direction: column;
    gap: 6px;
    width: 100%;
    padding: 12px 14px;
    border-radius: 11px;
    background: var(--card);
    border: 1px solid var(--line);
    text-align: left;
    transition: border-color 0.14s ease, background 0.14s ease, transform 0.14s ease;
  }

  .proj-health-card:hover {
    border-color: var(--card-border);
    background: var(--row-hover);
  }

  .proj-health-card.is-someday {
    opacity: 0.84;
  }

  .proj-card-top {
    display: flex;
    align-items: center;
    gap: 9px;
    width: 100%;
    min-width: 0;
  }

  .proj-card-title {
    flex: 1;
    min-width: 0;
    font-size: 14px;
    font-weight: 630;
    color: var(--ink);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .proj-card-pct {
    flex: none;
    font-size: 11.5px;
    font-weight: 600;
    color: var(--muted);
    font-variant-numeric: tabular-nums;
  }

  .proj-card-next {
    display: flex;
    align-items: baseline;
    gap: 4px;
    padding-left: 29px;
    font-size: 12.5px;
    color: var(--ink-soft);
    min-width: 0;
  }

  .next-prefix {
    color: var(--muted);
    font-weight: 560;
    flex: none;
  }

  .next-label {
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .proj-card-foot {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 5px;
    padding-left: 29px;
    font-size: 11.5px;
    color: var(--muted);
  }

  .foot-item {
    display: inline-flex;
    align-items: center;
    gap: 3px;
  }

  .foot-item.overdue {
    color: var(--danger);
    font-weight: 600;
  }

  .foot-dot {
    opacity: 0.5;
  }

  .foot-badge {
    font-weight: 600;
  }

  .foot-badge.tone-sun {
    color: var(--sun);
  }

  .foot-badge.tone-accent {
    color: var(--accent);
  }

  .foot-badge.tone-muted {
    color: var(--muted);
  }
</style>
