<script setup lang="ts">
import { VCard, VCardText, VCardTitle, VContainer } from 'vuetify/components'
import StatusCard from '../components/StatusCard.vue'
import PasskeyPanel from '../components/PasskeyPanel.vue'
import { phaseStatus } from '../status'

/** Where the desktop app's limits and budgets are explained. */
const desktopGuide =
  'https://github.com/Ordinatude-Labs/aerie/blob/main/docs/operations/desktop-app.md'
</script>

<template>
  <VContainer>
    <h1 class="text-h4 mb-4">
      Aerie
    </h1>
    <p class="text-body-1 mb-6">
      Remote execution and multi-machine coordination for one owner.
    </p>
    <StatusCard :lines="phaseStatus" />
    <VCard
      class="mt-6"
      data-test="limits"
    >
      <VCardTitle>Limits</VCardTitle>
      <VCardText>
        <p
          class="text-body-2 mb-2"
          data-test="limits-managed"
        >
          Usage limits, bot budgets, and project scope are
          <strong>managed from the desktop app or CLI</strong>. This web preview reads
          what the hub exposes; it has no loopback route for limits and does not
          pretend to set them.
        </p>
        <a
          :href="desktopGuide"
          target="_blank"
          rel="noopener"
          data-test="limits-desktop-link"
        >How limits are managed in the desktop app</a>
      </VCardText>
    </VCard>
    <PasskeyPanel />
  </VContainer>
</template>
