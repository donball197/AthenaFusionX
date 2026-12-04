<script lang="ts">
  import { onMount } from 'svelte';
  import { connectWS } from '$lib/core/NexusWS.js';
  import Page from './Page.svelte';

  onMount(() => {
    connectWS();
  });
</script>

<Page />
