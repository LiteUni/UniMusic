#import "sapling_internal.h"

#include <pthread.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

static pthread_mutex_t gHotLock = PTHREAD_MUTEX_INITIALIZER;
static NSMutableDictionary<NSString *, NSString *> *gHotSlots = nil;
static uint32_t gHandlerGeneration = 0;
static int32_t gReloadKind = 0;
static bool gIsReloading = false;
static bool gHotRestoring = false;
static char *gPendingDylibPath = NULL;
static char *gPendingRestartStatePath = NULL;
static char *gPendingRestartDylibPath = NULL;

static void EnsureSlotsLocked(void) {
  if (gHotSlots == nil) {
    gHotSlots = [[NSMutableDictionary alloc] init];
  }
}

static void ReplaceCString(char **slot, const char *value) {
  free(*slot);
  *slot = value != NULL ? strdup(value) : NULL;
}

int64_t SPLHandlerBase(void) {
  pthread_mutex_lock(&gHotLock);
  uint32_t gen = gHandlerGeneration;
  pthread_mutex_unlock(&gHotLock);
  if (gen == 0) {
    return 1;
  }
  return (int64_t)(((uint64_t)gen << 32) | 1ULL);
}

uint32_t SPLCurrentHandlerGeneration(void) {
  pthread_mutex_lock(&gHotLock);
  uint32_t gen = gHandlerGeneration;
  pthread_mutex_unlock(&gHotLock);
  return gen;
}

int32_t SPLHotReloadKind(void) {
  pthread_mutex_lock(&gHotLock);
  int32_t kind = gReloadKind;
  pthread_mutex_unlock(&gHotLock);
  return kind;
}

bool SPLHotIsReloading(void) {
  pthread_mutex_lock(&gHotLock);
  bool reloading = gIsReloading;
  pthread_mutex_unlock(&gHotLock);
  return reloading;
}

bool SPLHotIsRestoring(void) {
  pthread_mutex_lock(&gHotLock);
  bool restoring = gHotRestoring;
  pthread_mutex_unlock(&gHotLock);
  return restoring;
}

char *SPLHotCopySlot(const char *key) {
  if (key == NULL) {
    return strdup("");
  }
  NSString *nsKey = SPLStringFromUTF8(key);
  pthread_mutex_lock(&gHotLock);
  EnsureSlotsLocked();
  NSString *val = gHotSlots[nsKey];
  const char *utf8 = val != nil ? val.UTF8String : NULL;
  char *out = strdup(utf8 != NULL ? utf8 : "");
  pthread_mutex_unlock(&gHotLock);
  return out;
}

void SPLHotSetSlot(const char *key, const char *json) {
  if (key == NULL) {
    return;
  }
  NSString *nsKey = SPLStringFromUTF8(key);
  NSString *nsVal = SPLStringFromUTF8(json);
  pthread_mutex_lock(&gHotLock);
  EnsureSlotsLocked();
  gHotSlots[nsKey] = nsVal;
  pthread_mutex_unlock(&gHotLock);
}

void SPLHotClearSlots(void) {
  pthread_mutex_lock(&gHotLock);
  [gHotSlots removeAllObjects];
  pthread_mutex_unlock(&gHotLock);
}

void SPLHotEnterGeneration(int32_t reloadKind) {
  uint32_t activeGen = 0;
  pthread_mutex_lock(&gHotLock);
  gHandlerGeneration += 1;
  activeGen = gHandlerGeneration;
  gReloadKind = reloadKind;
  gIsReloading = false;
  gHotRestoring = reloadKind != 0;
  pthread_mutex_unlock(&gHotLock);
  SPLClearStaleEvents(activeGen);
}

void SPLHotFinishRestore(void) {
  pthread_mutex_lock(&gHotLock);
  bool wasRestoring = gHotRestoring;
  gHotRestoring = false;
  pthread_mutex_unlock(&gHotLock);
  if (!wasRestoring) {
    return;
  }
  SPLWindowFlushRecycled();
  SPLPanelFlushRecycled();
  SPLStatusItemFlushRecycled();
}

static void CleanupDisplacedDylib(char *displacedPath) {
  if (displacedPath != NULL) {
    unlink(displacedPath);
    free(displacedPath);
  }
}

static char *DetachDisplacedDylibLocked(char **slot, const char *incomingPath) {
  if (*slot == NULL || strcmp(*slot, incomingPath) == 0) {
    return NULL;
  }
  char *detached = *slot;
  *slot = NULL;
  return detached;
}

void SPLHotScheduleDylib(const char *dylibPath) {
  if (dylibPath == NULL || dylibPath[0] == '\0') {
    return;
  }
  pthread_mutex_lock(&gHotLock);
  char *displacedDylib = DetachDisplacedDylibLocked(&gPendingDylibPath, dylibPath);
  char *displacedRestartDylib = DetachDisplacedDylibLocked(&gPendingRestartDylibPath, dylibPath);
  ReplaceCString(&gPendingDylibPath, dylibPath);
  ReplaceCString(&gPendingRestartStatePath, NULL);
  ReplaceCString(&gPendingRestartDylibPath, NULL);
  gIsReloading = true;
  pthread_mutex_unlock(&gHotLock);
  CleanupDisplacedDylib(displacedDylib);
  CleanupDisplacedDylib(displacedRestartDylib);
  SPLWakeEventLoop();
}

bool SPLHotConsumePendingDylib(char **outDylibPath) {
  pthread_mutex_lock(&gHotLock);
  char *path = gPendingDylibPath;
  gPendingDylibPath = NULL;
  pthread_mutex_unlock(&gHotLock);
  if (path == NULL) {
    return false;
  }
  *outDylibPath = path;
  return true;
}

void SPLHotScheduleHostRestart(const char *stateFilePath, const char *nextDylibPath) {
  if (stateFilePath == NULL || stateFilePath[0] == '\0' || nextDylibPath == NULL ||
      nextDylibPath[0] == '\0') {
    return;
  }
  pthread_mutex_lock(&gHotLock);
  char *displacedDylib = DetachDisplacedDylibLocked(&gPendingDylibPath, nextDylibPath);
  char *displacedRestartDylib =
      DetachDisplacedDylibLocked(&gPendingRestartDylibPath, nextDylibPath);
  ReplaceCString(&gPendingRestartStatePath, stateFilePath);
  ReplaceCString(&gPendingRestartDylibPath, nextDylibPath);
  ReplaceCString(&gPendingDylibPath, NULL);
  gIsReloading = true;
  pthread_mutex_unlock(&gHotLock);
  CleanupDisplacedDylib(displacedDylib);
  CleanupDisplacedDylib(displacedRestartDylib);
  SPLWakeEventLoop();
}

bool SPLHotConsumeHostRestart(char **outStateFilePath, char **outDylibPath) {
  pthread_mutex_lock(&gHotLock);
  char *statePath = gPendingRestartStatePath;
  char *dylibPath = gPendingRestartDylibPath;
  gPendingRestartStatePath = NULL;
  gPendingRestartDylibPath = NULL;
  pthread_mutex_unlock(&gHotLock);
  if (statePath == NULL || dylibPath == NULL) {
    free(statePath);
    free(dylibPath);
    return false;
  }
  *outStateFilePath = statePath;
  *outDylibPath = dylibPath;
  return true;
}

bool SPLHotHasPendingTransition(void) {
  pthread_mutex_lock(&gHotLock);
  bool pending = gPendingDylibPath != NULL ||
                 (gPendingRestartStatePath != NULL && gPendingRestartDylibPath != NULL);
  pthread_mutex_unlock(&gHotLock);
  return pending;
}

bool SPLHotWriteStateFile(const char *path) {
  if (path == NULL || path[0] == '\0') {
    return false;
  }
  NSDictionary *slotsCopy = nil;
  pthread_mutex_lock(&gHotLock);
  EnsureSlotsLocked();
  slotsCopy = [gHotSlots copy];
  pthread_mutex_unlock(&gHotLock);

  NSDictionary *shellMeta = SPLWindowExportShellMeta();
  NSDictionary *payload = @{
    @"slots" : slotsCopy != nil ? slotsCopy : @{},
    @"shells" : shellMeta != nil ? shellMeta : @{},
  };

  SPLWindowFlushRecycled();
  SPLPanelFlushRecycled();
  SPLStatusItemFlushRecycled();

  NSError *err = nil;
  NSData *data = [NSJSONSerialization dataWithJSONObject:payload options:0 error:&err];
  if (data == nil || err != nil) {
    return false;
  }
  return [data writeToFile:SPLStringFromUTF8(path) atomically:YES] ? true : false;
}

bool SPLHotReadStateFile(const char *path) {
  if (path == NULL || path[0] == '\0') {
    return false;
  }
  NSString *nsPath = SPLStringFromUTF8(path);
  NSData *data = [NSData dataWithContentsOfFile:nsPath];
  unlink(path);
  if (data == nil) {
    return false;
  }
  id root = [NSJSONSerialization JSONObjectWithData:data options:0 error:nil];
  if (![root isKindOfClass:[NSDictionary class]]) {
    return false;
  }
  NSDictionary *dict = (NSDictionary *)root;
  id slotsObj = dict[@"slots"];
  if ([slotsObj isKindOfClass:[NSDictionary class]]) {
    pthread_mutex_lock(&gHotLock);
    EnsureSlotsLocked();
    [gHotSlots removeAllObjects];
    NSDictionary *slots = (NSDictionary *)slotsObj;
    for (id k in slots) {
      id v = slots[k];
      if ([k isKindOfClass:[NSString class]] && [v isKindOfClass:[NSString class]]) {
        gHotSlots[(NSString *)k] = (NSString *)v;
      }
    }
    pthread_mutex_unlock(&gHotLock);
  }
  id shellsObj = dict[@"shells"];
  if ([shellsObj isKindOfClass:[NSDictionary class]]) {
    SPLWindowImportShellMeta((NSDictionary *)shellsObj);
  }
  return true;
}

void SPLHotSetTestReloadMode(int32_t reloadKind, bool reloading) {
  pthread_mutex_lock(&gHotLock);
  gReloadKind = reloadKind;
  gIsReloading = reloading;
  pthread_mutex_unlock(&gHotLock);
}
