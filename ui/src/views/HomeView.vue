<script setup lang="ts">
import { VContainer } from 'vuetify/components'
import StatusCard from '../components/StatusCard.vue'
import PasskeyPanel from '../components/PasskeyPanel.vue'
import { phaseStatus } from '../status'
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
    <PasskeyPanel />
  </VContainer>
</template>
