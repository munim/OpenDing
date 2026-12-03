<script lang="ts">
  import SharedMiniCalendar from '../../pickers/MiniCalendar.svelte';
  import { parseIsoDate } from '../../views/model';
  import { buildMiniCalendar } from '../model';

  interface Props {
    todayIso: string;
    selectedIso: string | null;
    onSelectDate: (iso: string) => void;
    testIdPrefix?: string;
  }

  let { todayIso, selectedIso, onSelectDate, testIdPrefix }: Props = $props();

  function buildMonth(monthOffset: number) {
    const base = parseIsoDate(selectedIso ?? todayIso);
    const viewDate = new Date(base.getFullYear(), base.getMonth() + monthOffset, 1, 12, 0, 0, 0);
    return {
      label: viewDate.toLocaleDateString(undefined, { month: 'long', year: 'numeric' }),
      cells: buildMiniCalendar(viewDate.getFullYear(), viewDate.getMonth(), todayIso, selectedIso),
    };
  }
</script>

<SharedMiniCalendar {buildMonth} {onSelectDate} {testIdPrefix} />
