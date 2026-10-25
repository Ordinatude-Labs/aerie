<script setup lang="ts">
import { VApp, VContainer, VMain } from 'vuetify/components'
import StatusCard from './components/StatusCard.vue'
import PasskeyPanel from './components/PasskeyPanel.vue'
import { phaseStatus } from './status'
</script>

<template>
  <VApp>
    <VMain>
      <VContainer>
        <h1 class="text-h4 mb-4">
          Aerie
        </h1>
        <p class="text-body-1 mb-6">
          Remote execution and multi-machine coordination for one owner.
        </p>
        <StatusCard :lines="phaseStatus" />
        <PasskeyPanel />
      </VContainer>
    </VMain>
  </VApp>
</template>
