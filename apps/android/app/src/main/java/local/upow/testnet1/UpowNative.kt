package local.upow.testnet1

object UpowNative {
    init {
        System.loadLibrary("upow_android")
    }

    external fun nativeGetNetworkManifest(): String
    external fun nativeValidatePilotProfile(rawJson: String): String
    external fun nativeListWalletAccounts(walletsDir: String): String
    external fun nativeCreateWalletAccount(walletsDir: String, label: String, passphrase: String): String
    external fun nativeCreateWalletAccountWithOp(walletsDir: String, label: String, passphrase: String, opId: String): String
    external fun nativeSetActiveWalletAccount(walletsDir: String, accountId: String): String
    external fun nativeExportWalletRecovery(walletsDir: String, accountId: String, currentPass: String, backupPass: String): String
    external fun nativeImportWalletRecovery(walletsDir: String, codeOrJson: String, recoveryPass: String, label: String, localPass: String): String
    external fun nativeImportWalletRecoveryWithOp(walletsDir: String, codeOrJson: String, recoveryPass: String, label: String, localPass: String, opId: String): String
    external fun nativeVerifyWalletReopen(walletsDir: String, accountId: String, passphrase: String): String
    external fun nativeFinalizeWalletAccount(walletsDir: String, accountId: String, opId: String): String
    external fun nativePrepareRemoteTransfer(walletsDir: String, accountId: String, remoteUtxosJson: String, recipient: String, amount: String): String
    external fun nativePrepareRemoteTransferWithReserved(
        walletsDir: String,
        accountId: String,
        remoteUtxosJson: String,
        recipient: String,
        amount: String,
        reservedOutpointsJson: String,
    ): String
    external fun nativePrepareRemotePlanV2(
        walletsDir: String,
        accountId: String,
        remoteUtxosJson: String,
        intent: String,
        recipientsJson: String,
        burnAmount: String,
        reservedOutpointsJson: String,
    ): String
    external fun nativeComputeRemoteMax(
        walletsDir: String,
        accountId: String,
        remoteUtxosJson: String,
        intent: String,
        recipientCount: Int,
        reservedOutpointsJson: String,
    ): String
    external fun nativePoolControl(request: String): String
    external fun nativeValidateAddress(address: String): String
    external fun nativeSignPreparedTransfer(walletsDir: String, accountId: String, previewJson: String, passphrase: String): String
    external fun nativeClassifySubmitReceipt(
        httpStatus: Int,
        retryAfter: String,
        body: String,
        expectedTxid: String,
        expectedWitnessId: String,
        isGatewayWrapper: Int,
    ): String
    external fun nativeVerifyReleaseManifest(
        manifestRaw: String,
        signatureHex: String,
        pinnedRootsJson: String,
        policyFloorJson: String,
        expectedNetwork: String,
        expectedChannel: String,
        expectedPlatform: String,
        expectedSourceOrigin: String,
        nowUnix: Long,
        currentVersion: String,
    ): String
    external fun nativeCurrentRemoteSessionGen(): Long
    external fun nativeEvalRemoteWorkSlice(jobJson: String, maxNonces: Int, cpuDutyPct: Int): String
    external fun nativeEvalRemoteWorkSliceWithGen(jobJson: String, maxNonces: Int, cpuDutyPct: Int, sessionGen: Long): String
    external fun nativeEvalRemoteWorkSliceWithGenSlot(jobJson: String, maxNonces: Int, cpuDutyPct: Int, sessionGen: Long, workerSlot: Int): String
    external fun nativeStopRemoteMiner(): String
}
