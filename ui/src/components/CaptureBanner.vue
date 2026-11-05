<script setup lang="ts">
/**
 * The banner that says a machine is capturing.
 *
 * A capture prints a line on the machine that captures, which is the witness for the person
 * sitting at it. This is the witness for everybody else: the owner of a fleet of ten machines
 * cannot watch ten terminals, and "is somebody reading a screen right now" is the question that
 * matters after the fact as much as during it.
 *
 * The hub holds the state in memory and clears it when the agent's session closes
 * (`crates/hub/src/captures.rs`), so this banner disappearing means the agent that reported the
 * capture is gone — not that the capture finished. The text says "is capturing" and names the
 * remaining consent, which is the honest wording for what the hub can know.
 *
 * # Why this one polls
 *
 * Every other read on this surface is a gesture: a page asks when it is opened. A banner that
 * appeared when a page was opened would be a report about the past, which is the opposite of what
 * it is for, so this component reads on a timer. What it reads is five facts about a kind of
 * capture — never a frame, a path, or anything a capture read — and the route behind it is a read
 * with no side effect. That is why polling here is not the exposure that polling a screenshot
 * would be.
 *
 * A refused read empties the banner rather than showing an error. A banner that shouted about an
 * expired key on every page would train people to ignore the one that matters.
 */
import { computed, onBeforeUnmount, onMounted, ref } from 'vue'
import { VAlert } from 'vuetify/components'
import { createHttpAdminClient } from '../api/admin'
import type { AdminCapture, AdminClient } from '../api/admin'
import { apiConfig } from '../api/config'

const props = defineProps<{
  /** The client, which a test injects. Without one the component builds its own from the key. */
  client?: AdminClient
  /** How often to read, in milliseconds. */
  everyMs?: number
}>()

const captures = ref<AdminCapture[]>([])
let timer: ReturnType<typeof setInterval> | null = null

/** The client to read with, or null when no key has been typed on this page load. */
function reader(): AdminClient | null {
  if (props.client != null) {
    return props.client
  }
  const config = apiConfig()
  if (config.token === '') {
    return null
  }
  return createHttpAdminClient({ baseUrl: config.baseUrl, token: config.token })
}

/** Reads the captures, and forgets them when the read is refused. */
async function refresh(): Promise<void> {
  const client = reader()
  if (client == null) {
    captures.value = []
    return
  }
  try {
    captures.value = await client.captures()
  } catch {
    captures.value = []
  }
}

onMounted(() => {
  void refresh()
  timer = setInterval(() => void refresh(), props.everyMs ?? 5000)
})

onBeforeUnmount(() => {
  if (timer != null) {
    clearInterval(timer)
    timer = null
  }
})

/** How long a capture has left, in words. */
function left(seconds: number): string {
  if (seconds >= 3600) {
    return `${Math.floor(seconds / 3600)}h ${Math.floor((seconds % 3600) / 60)}m`
  }
  if (seconds >= 60) {
    return `${Math.floor(seconds / 60)}m ${seconds % 60}s`
  }
  return `${seconds}s`
}

/** The line the banner shows, which is one capture or a count of them. */
const text = computed<string>(() => {
  if (captures.value.length === 0) {
    return ''
  }
  const only = captures.value.length === 1 ? captures.value[0] : undefined
  if (only != null) {
    return `${only.hostname} is capturing the ${only.kind} for ${only.account}, ${left(only.seconds_left)} of consent left`
  }
  const machines = [...new Set(captures.value.map((capture) => capture.hostname))]
  const kinds = [...new Set(captures.value.map((capture) => capture.kind))].join(', ')
  return `${machines.length} machines are capturing: ${machines.join(', ')} (${kinds})`
})
</script>

<template>
  <VAlert
    v-if="text !== ''"
    class="capture-banner"
    color="warning"
    density="compact"
    icon="mdi-record-rec"
    variant="tonal"
  >
    {{ text }}
  </VAlert>
</template>
