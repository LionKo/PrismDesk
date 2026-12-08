// Windows CNG (BCrypt) implementation of moonlight-common-c's PlatformCrypto.h.
// Eliminates any OpenSSL or MbedTLS external C library dependency while preserving
// exact AES-128-GCM, AES-128-CBC (chaining + PKCS7), and 512-packet replay window semantics.

#include "Limelight-internal.h"
#include <windows.h>
#include <bcrypt.h>
#include <stdlib.h>
#include <string.h>

#ifndef NT_SUCCESS
#define NT_SUCCESS(Status) (((NTSTATUS)(Status)) >= 0)
#endif

typedef struct _WIN_CRYPTO_STATE {
    BCRYPT_ALG_HANDLE hAlg;
    BCRYPT_KEY_HANDLE hKey;
    BCRYPT_ALG_HANDLE hEcbAlg;
    BCRYPT_KEY_HANDLE hEcbKey;
    int algorithm;
    unsigned char keyBytes[16];
    unsigned char ecbKeyBytes[16];
    unsigned char cbcIv[16];
    bool hasKey;
    bool hasEcbKey;
    bool hasIv;
} WIN_CRYPTO_STATE;

static int addPkcs7PaddingInPlace(unsigned char* plaintext, int plaintextLen) {
    int paddedLength = ROUND_TO_PKCS7_PADDED_LEN(plaintextLen);
    unsigned char paddingByte = (unsigned char)(16 - (plaintextLen % 16));
    memset(&plaintext[plaintextLen], paddingByte, (size_t)(paddedLength - plaintextLen));
    return paddedLength;
}

static bool ensureKeyInitialized(WIN_CRYPTO_STATE* st, int algorithm, unsigned char* key, int keyLength) {
    if (keyLength != 16) {
        return false;
    }

    if (st->hasKey && st->algorithm == algorithm && memcmp(st->keyBytes, key, 16) == 0) {
        return true;
    }

    if (st->hKey) {
        BCryptDestroyKey(st->hKey);
        st->hKey = NULL;
    }
    if (st->hAlg) {
        BCryptCloseAlgorithmProvider(st->hAlg, 0);
        st->hAlg = NULL;
    }
    st->hasKey = false;

    NTSTATUS status = BCryptOpenAlgorithmProvider(&st->hAlg, BCRYPT_AES_ALGORITHM, NULL, 0);
    if (!NT_SUCCESS(status)) {
        return false;
    }

    const wchar_t* chainMode = (algorithm == ALGORITHM_AES_GCM)
        ? BCRYPT_CHAIN_MODE_GCM
        : BCRYPT_CHAIN_MODE_CBC;
    ULONG chainModeBytes = (ULONG)((wcslen(chainMode) + 1) * sizeof(wchar_t));

    status = BCryptSetProperty(
        st->hAlg,
        BCRYPT_CHAINING_MODE,
        (PUCHAR)chainMode,
        chainModeBytes,
        0
    );
    if (!NT_SUCCESS(status)) {
        BCryptCloseAlgorithmProvider(st->hAlg, 0);
        st->hAlg = NULL;
        return false;
    }

    status = BCryptGenerateSymmetricKey(
        st->hAlg,
        &st->hKey,
        NULL,
        0,
        key,
        (ULONG)keyLength,
        0
    );
    if (!NT_SUCCESS(status)) {
        BCryptCloseAlgorithmProvider(st->hAlg, 0);
        st->hAlg = NULL;
        return false;
    }

    memcpy(st->keyBytes, key, 16);
    st->algorithm = algorithm;
    st->hasKey = true;
    return true;
}

static bool ensureEcbKeyInitialized(WIN_CRYPTO_STATE* st, unsigned char* key, int keyLength) {
    if (keyLength != 16) {
        return false;
    }

    if (st->hasEcbKey && memcmp(st->ecbKeyBytes, key, 16) == 0) {
        return true;
    }

    if (st->hEcbKey) {
        BCryptDestroyKey(st->hEcbKey);
        st->hEcbKey = NULL;
    }
    if (st->hEcbAlg) {
        BCryptCloseAlgorithmProvider(st->hEcbAlg, 0);
        st->hEcbAlg = NULL;
    }
    st->hasEcbKey = false;

    NTSTATUS status = BCryptOpenAlgorithmProvider(&st->hEcbAlg, BCRYPT_AES_ALGORITHM, NULL, 0);
    if (!NT_SUCCESS(status)) {
        return false;
    }

    const wchar_t* chainMode = BCRYPT_CHAIN_MODE_ECB;
    ULONG chainModeBytes = (ULONG)((wcslen(chainMode) + 1) * sizeof(wchar_t));
    status = BCryptSetProperty(
        st->hEcbAlg,
        BCRYPT_CHAINING_MODE,
        (PUCHAR)chainMode,
        chainModeBytes,
        0
    );
    if (!NT_SUCCESS(status)) {
        BCryptCloseAlgorithmProvider(st->hEcbAlg, 0);
        st->hEcbAlg = NULL;
        return false;
    }

    status = BCryptGenerateSymmetricKey(
        st->hEcbAlg,
        &st->hEcbKey,
        NULL,
        0,
        key,
        (ULONG)keyLength,
        0
    );
    if (!NT_SUCCESS(status)) {
        BCryptCloseAlgorithmProvider(st->hEcbAlg, 0);
        st->hEcbAlg = NULL;
        return false;
    }

    memcpy(st->ecbKeyBytes, key, 16);
    st->hasEcbKey = true;
    return true;
}

static uint64_t loadBe64(const unsigned char* p) {
    return ((uint64_t)p[0] << 56) |
           ((uint64_t)p[1] << 48) |
           ((uint64_t)p[2] << 40) |
           ((uint64_t)p[3] << 32) |
           ((uint64_t)p[4] << 24) |
           ((uint64_t)p[5] << 16) |
           ((uint64_t)p[6] << 8)  |
           ((uint64_t)p[7]);
}

static void storeBe64(unsigned char* p, uint64_t v) {
    p[0] = (unsigned char)(v >> 56);
    p[1] = (unsigned char)(v >> 48);
    p[2] = (unsigned char)(v >> 40);
    p[3] = (unsigned char)(v >> 32);
    p[4] = (unsigned char)(v >> 24);
    p[5] = (unsigned char)(v >> 16);
    p[6] = (unsigned char)(v >> 8);
    p[7] = (unsigned char)(v);
}

static bool aesEcbEncryptBlock(BCRYPT_KEY_HANDLE hEcbKey, const unsigned char in[16], unsigned char out[16]) {
    unsigned char tmp[16];
    memcpy(tmp, in, 16);
    ULONG outLen = 0;
    NTSTATUS status = BCryptEncrypt(
        hEcbKey,
        tmp,
        16,
        NULL,
        NULL,
        0,
        out,
        16,
        &outLen,
        0
    );
    return NT_SUCCESS(status) && outLen == 16;
}

// GF(2^128) multiplication modulo x^128 + x^7 + x^2 + x + 1 (NIST SP 800-38D §6.3).
static void gf128Mul(uint64_t xHi, uint64_t xLo, uint64_t yHi, uint64_t yLo,
                     uint64_t* outHi, uint64_t* outLo) {
    uint64_t zHi = 0;
    uint64_t zLo = 0;
    uint64_t vHi = yHi;
    uint64_t vLo = yLo;

    for (int i = 0; i < 128; i++) {
        uint64_t bit = (i < 64) ? ((xHi >> (63 - i)) & 1ULL) : ((xLo >> (127 - i)) & 1ULL);
        if (bit) {
            zHi ^= vHi;
            zLo ^= vLo;
        }
        uint64_t lsb = vLo & 1ULL;
        vLo = (vLo >> 1) | (vHi << 63);
        vHi >>= 1;
        if (lsb) {
            vHi ^= 0xE100000000000000ULL;
        }
    }

    *outHi = zHi;
    *outLo = zLo;
}

static void ghashUpdate(uint64_t hHi, uint64_t hLo,
                        uint64_t* stateHi, uint64_t* stateLo,
                        const unsigned char* data, size_t len) {
    size_t offset = 0;
    while (offset < len) {
        unsigned char block[16];
        memset(block, 0, sizeof(block));
        size_t take = len - offset;
        if (take > 16) {
            take = 16;
        }
        memcpy(block, data + offset, take);
        *stateHi ^= loadBe64(block);
        *stateLo ^= loadBe64(block + 8);
        gf128Mul(*stateHi, *stateLo, hHi, hLo, stateHi, stateLo);
        offset += take;
    }
}

static void ghashEmptyAad(uint64_t hHi, uint64_t hLo,
                          const unsigned char* data, size_t len,
                          unsigned char out[16]) {
    uint64_t yHi = 0;
    uint64_t yLo = 0;
    if (data && len > 0) {
        ghashUpdate(hHi, hLo, &yHi, &yLo, data, len);
    }

    unsigned char lenBlock[16];
    memset(lenBlock, 0, sizeof(lenBlock));
    storeBe64(lenBlock + 8, (uint64_t)len * 8ULL);
    yHi ^= loadBe64(lenBlock);
    yLo ^= loadBe64(lenBlock + 8);
    gf128Mul(yHi, yLo, hHi, hLo, &yHi, &yLo);

    storeBe64(out, yHi);
    storeBe64(out + 8, yLo);
}

static void gcmInc32(unsigned char counter[16]) {
    uint32_t v = ((uint32_t)counter[12] << 24) |
                 ((uint32_t)counter[13] << 16) |
                 ((uint32_t)counter[14] << 8)  |
                 ((uint32_t)counter[15]);
    v += 1U;
    counter[12] = (unsigned char)(v >> 24);
    counter[13] = (unsigned char)(v >> 16);
    counter[14] = (unsigned char)(v >> 8);
    counter[15] = (unsigned char)(v);
}

static bool gcmGctr(BCRYPT_KEY_HANDLE hEcbKey, const unsigned char icb[16],
                    const unsigned char* input, int inputLen, unsigned char* output) {
    unsigned char cb[16];
    memcpy(cb, icb, 16);

    int offset = 0;
    while (offset < inputLen) {
        unsigned char ks[16];
        if (!aesEcbEncryptBlock(hEcbKey, cb, ks)) {
            return false;
        }
        int take = inputLen - offset;
        if (take > 16) {
            take = 16;
        }
        for (int i = 0; i < take; i++) {
            output[offset + i] = input[offset + i] ^ ks[i];
        }
        gcmInc32(cb);
        offset += take;
    }
    return true;
}

// NIST SP 800-38D AES-128-GCM for arbitrary nonce lengths (e.g. 16-byte legacy GFE IVs),
// built directly on Windows CNG AES-ECB so zero external crypto libraries are required.
static bool gcmArbitraryIvEncrypt(WIN_CRYPTO_STATE* st,
                                  unsigned char* key, int keyLength,
                                  const unsigned char* iv, int ivLength,
                                  unsigned char* tag, int tagLength,
                                  const unsigned char* inputData, int inputDataLength,
                                  unsigned char* outputData, int* outputDataLength) {
    if (!ensureEcbKeyInitialized(st, key, keyLength)) {
        return false;
    }

    unsigned char zeroBlock[16] = { 0 };
    unsigned char hBytes[16];
    if (!aesEcbEncryptBlock(st->hEcbKey, zeroBlock, hBytes)) {
        return false;
    }
    uint64_t hHi = loadBe64(hBytes);
    uint64_t hLo = loadBe64(hBytes + 8);

    unsigned char j0[16];
    ghashEmptyAad(hHi, hLo, iv, (size_t)ivLength, j0);

    unsigned char ctr[16];
    memcpy(ctr, j0, 16);
    gcmInc32(ctr);

    if (inputDataLength > 0) {
        if (!inputData || !outputData) {
            return false;
        }
        if (!gcmGctr(st->hEcbKey, ctr, inputData, inputDataLength, outputData)) {
            return false;
        }
    }

    unsigned char s[16];
    ghashEmptyAad(hHi, hLo, outputData, (size_t)inputDataLength, s);

    unsigned char ej0[16];
    if (!aesEcbEncryptBlock(st->hEcbKey, j0, ej0)) {
        return false;
    }

    for (int i = 0; i < tagLength; i++) {
        tag[i] = s[i] ^ ej0[i];
    }
    *outputDataLength = inputDataLength;
    return true;
}

static bool gcmArbitraryIvDecrypt(WIN_CRYPTO_STATE* st,
                                  unsigned char* key, int keyLength,
                                  const unsigned char* iv, int ivLength,
                                  const unsigned char* tag, int tagLength,
                                  const unsigned char* inputData, int inputDataLength,
                                  unsigned char* outputData, int* outputDataLength) {
    if (!ensureEcbKeyInitialized(st, key, keyLength)) {
        return false;
    }

    unsigned char zeroBlock[16] = { 0 };
    unsigned char hBytes[16];
    if (!aesEcbEncryptBlock(st->hEcbKey, zeroBlock, hBytes)) {
        return false;
    }
    uint64_t hHi = loadBe64(hBytes);
    uint64_t hLo = loadBe64(hBytes + 8);

    unsigned char j0[16];
    ghashEmptyAad(hHi, hLo, iv, (size_t)ivLength, j0);

    unsigned char s[16];
    ghashEmptyAad(hHi, hLo, inputData, (size_t)inputDataLength, s);

    unsigned char ej0[16];
    if (!aesEcbEncryptBlock(st->hEcbKey, j0, ej0)) {
        return false;
    }

    unsigned char diff = 0;
    for (int i = 0; i < tagLength; i++) {
        diff |= (unsigned char)((s[i] ^ ej0[i]) ^ tag[i]);
    }
    if (diff != 0) {
        return false;
    }

    unsigned char ctr[16];
    memcpy(ctr, j0, 16);
    gcmInc32(ctr);

    if (inputDataLength > 0) {
        if (!inputData || !outputData) {
            return false;
        }
        if (!gcmGctr(st->hEcbKey, ctr, inputData, inputDataLength, outputData)) {
            return false;
        }
    }

    *outputDataLength = inputDataLength;
    return true;
}

static bool isReplayedMessage(PPLT_CRYPTO_CONTEXT ctx, int algorithm, int flags,
                              unsigned char replayWindowIndex, unsigned int sequenceNumber) {
    if (algorithm == ALGORITHM_AES_CBC || (flags & CIPHER_FLAG_NO_REPLAY_CHECK)) {
        return false;
    }

    if (replayWindowIndex >= ctx->replayWindowCount) {
        return true;
    }

    PREPLAY_WINDOW window = &ctx->replayWindows[replayWindowIndex];
    if (!window->decryptedAuthedMessage) {
        return false;
    }

    uint32_t diff = sequenceNumber - window->lastDecryptedAuthedSeqNum;
    if (diff > 0 && diff < 0x80000000U) {
        return false;
    }

    if (diff == 0) {
        return true;
    }

    uint32_t offset = window->lastDecryptedAuthedSeqNum - sequenceNumber;
    if (offset >= REPLAY_WINDOW_SIZE) {
        return true;
    }

    int wordIndex = (int)(offset / 64);
    int bitIndex = (int)(offset % 64);
    return (window->replayWindow[wordIndex] & ((uint64_t)1 << bitIndex)) != 0;
}

static void shiftReplayWindow(PREPLAY_WINDOW window, uint32_t shift) {
    if (shift >= REPLAY_WINDOW_SIZE) {
        memset(window->replayWindow, 0, sizeof(window->replayWindow));
        window->replayWindow[0] = 1;
        return;
    }

    int wordShift = (int)(shift / 64);
    int bitShift = (int)(shift % 64);

    for (int i = REPLAY_WINDOW_WORDS - 1; i >= 0; i--) {
        uint64_t val = 0;
        if (i >= wordShift) {
            val = window->replayWindow[i - wordShift] << bitShift;
            if (bitShift > 0 && i > wordShift) {
                val |= window->replayWindow[i - wordShift - 1] >> (64 - bitShift);
            }
        }
        window->replayWindow[i] = val;
    }

    window->replayWindow[0] |= 1;
}

static void recordSuccessfulAuthenticatedDecryption(PPLT_CRYPTO_CONTEXT ctx, int flags,
                                                    unsigned char replayWindowIndex,
                                                    unsigned int sequenceNumber) {
    if (flags & CIPHER_FLAG_NO_REPLAY_CHECK) {
        return;
    }

    if (replayWindowIndex >= ctx->replayWindowCount) {
        return;
    }

    PREPLAY_WINDOW window = &ctx->replayWindows[replayWindowIndex];
    if (!window->decryptedAuthedMessage) {
        window->decryptedAuthedMessage = true;
        window->lastDecryptedAuthedSeqNum = sequenceNumber;
        memset(window->replayWindow, 0, sizeof(window->replayWindow));
        window->replayWindow[0] = 1;
        return;
    }

    uint32_t diff = sequenceNumber - window->lastDecryptedAuthedSeqNum;
    if (diff > 0 && diff < 0x80000000U) {
        shiftReplayWindow(window, diff);
        window->lastDecryptedAuthedSeqNum = sequenceNumber;
    } else if (diff >= 0x80000000U) {
        uint32_t offset = window->lastDecryptedAuthedSeqNum - sequenceNumber;
        if (offset < REPLAY_WINDOW_SIZE) {
            int wordIndex = (int)(offset / 64);
            int bitIndex = (int)(offset % 64);
            window->replayWindow[wordIndex] |= ((uint64_t)1 << bitIndex);
        }
    }
}

PPLT_CRYPTO_CONTEXT PltCreateCryptoContext(unsigned char replayWindowCount) {
    PPLT_CRYPTO_CONTEXT ctx = (PPLT_CRYPTO_CONTEXT)calloc(
        1,
        sizeof(*ctx) + ((size_t)replayWindowCount * sizeof(REPLAY_WINDOW))
    );
    if (!ctx) {
        return NULL;
    }

    WIN_CRYPTO_STATE* state = (WIN_CRYPTO_STATE*)calloc(1, sizeof(WIN_CRYPTO_STATE));
    if (!state) {
        free(ctx);
        return NULL;
    }

    ctx->replayWindowCount = replayWindowCount;
    ctx->ctx = (EVP_CIPHER_CTX*)state;
    ctx->initialized = false;
    return ctx;
}

void PltDestroyCryptoContext(PPLT_CRYPTO_CONTEXT ctx) {
    if (!ctx) {
        return;
    }

    WIN_CRYPTO_STATE* state = (WIN_CRYPTO_STATE*)ctx->ctx;
    if (state) {
        if (state->hKey) {
            BCryptDestroyKey(state->hKey);
        }
        if (state->hAlg) {
            BCryptCloseAlgorithmProvider(state->hAlg, 0);
        }
        if (state->hEcbKey) {
            BCryptDestroyKey(state->hEcbKey);
        }
        if (state->hEcbAlg) {
            BCryptCloseAlgorithmProvider(state->hEcbAlg, 0);
        }
        SecureZeroMemory(state, sizeof(*state));
        free(state);
    }

    free(ctx);
}

bool PltEncryptMessage(PPLT_CRYPTO_CONTEXT ctx, int algorithm, int flags,
                       unsigned char* key, int keyLength,
                       unsigned char* iv, int ivLength,
                       unsigned char* tag, int tagLength,
                       unsigned char* inputData, int inputDataLength,
                       unsigned char* outputData, int* outputDataLength) {
    if (!ctx || !ctx->ctx || !key || !iv || !outputDataLength) {
        return false;
    }

    WIN_CRYPTO_STATE* st = (WIN_CRYPTO_STATE*)ctx->ctx;

    if (algorithm == ALGORITHM_AES_GCM) {
        if (!tag || tagLength <= 0 || tagLength > 16 || ivLength <= 0 || inputDataLength < 0) {
            return false;
        }

        if (ivLength != 12) {
            if (!gcmArbitraryIvEncrypt(
                    st,
                    key,
                    keyLength,
                    iv,
                    ivLength,
                    tag,
                    tagLength,
                    inputData,
                    inputDataLength,
                    outputData,
                    outputDataLength)) {
                return false;
            }
            ctx->initialized = true;
            return true;
        }

        if (!ensureKeyInitialized(st, algorithm, key, keyLength)) {
            return false;
        }

        BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO authInfo;
        BCRYPT_INIT_AUTH_MODE_INFO(authInfo);
        authInfo.pbNonce = iv;
        authInfo.cbNonce = (ULONG)ivLength;
        authInfo.pbTag = tag;
        authInfo.cbTag = (ULONG)tagLength;

        ULONG outLen = 0;
        NTSTATUS status = BCryptEncrypt(
            st->hKey,
            inputData,
            (ULONG)inputDataLength,
            &authInfo,
            NULL,
            0,
            outputData,
            (ULONG)inputDataLength,
            &outLen,
            0
        );
        if (!NT_SUCCESS(status)) {
            return false;
        }

        *outputDataLength = (int)outLen;
        ctx->initialized = true;
        return true;
    } else if (algorithm == ALGORITHM_AES_CBC) {
        if (!ensureKeyInitialized(st, algorithm, key, keyLength)) {
            return false;
        }
        if (ivLength != 16) {
            return false;
        }

        if (!st->hasIv || (flags & CIPHER_FLAG_RESET_IV)) {
            memcpy(st->cbcIv, iv, 16);
            st->hasIv = true;
        }

        ULONG encFlags = 0;
        ULONG outCapacity = (ULONG)inputDataLength;
        if (flags & CIPHER_FLAG_PAD_TO_BLOCK_SIZE) {
            inputDataLength = addPkcs7PaddingInPlace(inputData, inputDataLength);
            outCapacity = (ULONG)inputDataLength;
        } else if (flags & CIPHER_FLAG_FINISH) {
            encFlags = BCRYPT_BLOCK_PADDING;
            outCapacity = (ULONG)ROUND_TO_PKCS7_PADDED_LEN(inputDataLength);
        }

        ULONG outLen = 0;
        NTSTATUS status = BCryptEncrypt(
            st->hKey,
            inputData,
            (ULONG)inputDataLength,
            NULL,
            st->cbcIv,
            16,
            outputData,
            outCapacity,
            &outLen,
            encFlags
        );
        if (!NT_SUCCESS(status)) {
            return false;
        }

        *outputDataLength = (int)outLen;
        ctx->initialized = true;
        return true;
    }

    return false;
}

bool PltDecryptMessage(PPLT_CRYPTO_CONTEXT ctx, int algorithm, int flags,
                       unsigned char replayWindowIndex,
                       unsigned int sequenceNumber,
                       unsigned char* key, int keyLength,
                       unsigned char* iv, int ivLength,
                       unsigned char* tag, int tagLength,
                       unsigned char* inputData, int inputDataLength,
                       unsigned char* outputData, int* outputDataLength) {
    if (!ctx || !ctx->ctx || !key || !iv || !outputDataLength) {
        return false;
    }

    if (isReplayedMessage(ctx, algorithm, flags, replayWindowIndex, sequenceNumber)) {
        return false;
    }

    WIN_CRYPTO_STATE* st = (WIN_CRYPTO_STATE*)ctx->ctx;

    if (algorithm == ALGORITHM_AES_GCM) {
        if (!tag || tagLength <= 0 || tagLength > 16 || ivLength <= 0 || inputDataLength < 0) {
            return false;
        }

        if (ivLength != 12) {
            if (!gcmArbitraryIvDecrypt(
                    st,
                    key,
                    keyLength,
                    iv,
                    ivLength,
                    tag,
                    tagLength,
                    inputData,
                    inputDataLength,
                    outputData,
                    outputDataLength)) {
                return false;
            }
            recordSuccessfulAuthenticatedDecryption(ctx, flags, replayWindowIndex, sequenceNumber);
            ctx->initialized = true;
            return true;
        }

        if (!ensureKeyInitialized(st, algorithm, key, keyLength)) {
            return false;
        }

        BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO authInfo;
        BCRYPT_INIT_AUTH_MODE_INFO(authInfo);
        authInfo.pbNonce = iv;
        authInfo.cbNonce = (ULONG)ivLength;
        authInfo.pbTag = tag;
        authInfo.cbTag = (ULONG)tagLength;

        ULONG outLen = 0;
        NTSTATUS status = BCryptDecrypt(
            st->hKey,
            inputData,
            (ULONG)inputDataLength,
            &authInfo,
            NULL,
            0,
            outputData,
            (ULONG)inputDataLength,
            &outLen,
            0
        );
        if (!NT_SUCCESS(status)) {
            return false;
        }

        recordSuccessfulAuthenticatedDecryption(ctx, flags, replayWindowIndex, sequenceNumber);
        *outputDataLength = (int)outLen;
        ctx->initialized = true;
        return true;
    } else if (algorithm == ALGORITHM_AES_CBC) {
        if (!ensureKeyInitialized(st, algorithm, key, keyLength)) {
            return false;
        }
        if (ivLength != 16) {
            return false;
        }

        if (!st->hasIv || (flags & CIPHER_FLAG_RESET_IV)) {
            memcpy(st->cbcIv, iv, 16);
            st->hasIv = true;
        }

        ULONG decFlags = (flags & CIPHER_FLAG_FINISH) ? BCRYPT_BLOCK_PADDING : 0;
        ULONG outCapacity = (ULONG)ROUND_TO_PKCS7_PADDED_LEN(inputDataLength);
        ULONG outLen = 0;

        NTSTATUS status = BCryptDecrypt(
            st->hKey,
            inputData,
            (ULONG)inputDataLength,
            NULL,
            st->cbcIv,
            16,
            outputData,
            outCapacity,
            &outLen,
            decFlags
        );
        if (!NT_SUCCESS(status)) {
            return false;
        }

        *outputDataLength = (int)outLen;
        ctx->initialized = true;
        return true;
    }

    return false;
}

void PltGenerateRandomData(unsigned char* data, int length) {
    if (!data || length <= 0) {
        return;
    }
    BCryptGenRandom(NULL, data, (ULONG)length, BCRYPT_USE_SYSTEM_PREFERRED_RNG);
}
