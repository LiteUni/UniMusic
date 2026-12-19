#import <CoreServices/CoreServices.h>
#import <Foundation/Foundation.h>
#import <QuartzCore/QuartzCore.h>

#include <dlfcn.h>
#include <errno.h>
#include <pthread.h>
#include <signal.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

#import "sapling_internal.h"

static void LogStderr(NSString *text) {
  NSData *data = [text dataUsingEncoding:NSUTF8StringEncoding];
  if (data.length > 0) {
    (void)write(STDERR_FILENO, data.bytes, data.length);
  }
}

typedef int (*SPLGuestMainFn)(int argc, char **argv);

static pthread_mutex_t gHostLock = PTHREAD_MUTEX_INITIALIZER;
static NSString *gRootDir = nil;
static NSString *gPkgDir = nil;
static NSString *gTargetName = nil;
static NSString *gHostBinPath = nil;
static NSString *gDevScriptPath = nil;
static NSString *gSaplingPrefix = nil;
static NSString *gPkgPrefix = nil;
static uint32_t gNextBuildGen = 2;
static int32_t gPendingBuildKind = 0;
static BOOL gBuildRunning = NO;
static double gPendingBuildStartedAt = 0.0;

static dispatch_queue_t gFsQueue = nil;
static dispatch_queue_t gBuildQueue = nil;
static FSEventStreamRef gFsStream = NULL;
static dispatch_source_t gSigUsr1 = NULL;
static dispatch_source_t gSigUsr2 = NULL;

static BOOL IsIgnoredFileName(NSString *name) {
  if (name.length == 0 || [name hasPrefix:@"."]) {
    return YES;
  }
  return [name hasSuffix:@"~"] || [name hasSuffix:@".swp"] || [name hasSuffix:@".tmp"] ||
         [name hasSuffix:@".bak"];
}

static BOOL PathIsInsideWatchScope(NSString *path) {
  if ([path hasPrefix:gPkgPrefix]) {
    return YES;
  }
  NSArray<NSString *> *saplingWatched = @[
    [gSaplingPrefix stringByAppendingString:@"src/"],
    [gSaplingPrefix stringByAppendingString:@"native/"],
    [gSaplingPrefix stringByAppendingString:@"include/"],
    [gSaplingPrefix stringByAppendingString:@"dev/"],
  ];
  for (NSString *prefix in saplingWatched) {
    if ([path hasPrefix:prefix]) {
      return YES;
    }
  }
  NSString *saplingManifest = [gSaplingPrefix stringByAppendingString:@"narra.toml"];
  return [path isEqualToString:saplingManifest];
}

static int32_t ClassifyChangedPath(NSString *rawPath) {
  NSString *path = [rawPath stringByStandardizingPath];
  if ([path containsString:@"/.git/"] || [path containsString:@"/build/"] ||
      [path containsString:@"/.narra/"] || [path containsString:@"/.devenv"] ||
      [path containsString:@"/target/"] || [path containsString:@"/node_modules/"]) {
    return 0;
  }
  if (IsIgnoredFileName(path.lastPathComponent)) {
    return 0;
  }
  if (!PathIsInsideWatchScope(path)) {
    return 0;
  }
  if ([path hasSuffix:@".m"] || [path hasSuffix:@".h"]) {
    return 2;
  }
  if ([path hasSuffix:@".nra"] || [path.lastPathComponent isEqualToString:@"narra.toml"]) {
    return 1;
  }
  return 0;
}

static BOOL RunDevBuildCommand(NSArray<NSString *> *args, NSString **outText) {
  NSTask *task = [[NSTask alloc] init];
  task.executableURL = [NSURL fileURLWithPath:@"/bin/bash"];
  task.arguments = args;
  NSPipe *pipe = [NSPipe pipe];
  task.standardOutput = pipe;
  task.standardError = pipe;

  NSError *launchErr = nil;
  if (![task launchAndReturnError:&launchErr]) {
    if (outText != NULL) {
      *outText = launchErr != nil ? launchErr.localizedDescription : @"failed to launch bash";
    }
    return NO;
  }

  NSData *data = [pipe.fileHandleForReading readDataToEndOfFileAndReturnError:nil];
  [task waitUntilExit];
  if (outText != NULL) {
    NSString *decoded =
        data != nil ? [[NSString alloc] initWithData:data encoding:NSUTF8StringEncoding] : @"";
    *outText = decoded != nil ? decoded : @"";
  }
  return task.terminationStatus == 0;
}

static void ExecuteBuild(int32_t kind) {
  uint32_t gen = 0;
  pthread_mutex_lock(&gHostLock);
  gen = gNextBuildGen++;
  gPendingBuildStartedAt = CACurrentMediaTime();
  pthread_mutex_unlock(&gHostLock);

  NSString *hotDir = [gRootDir stringByAppendingPathComponent:@"build/hot"];
  NSString *dylibOut =
      [hotDir stringByAppendingPathComponent:[NSString stringWithFormat:@"guest-%@-%u.dylib",
                                                                        gTargetName, gen]];
  NSString *output = nil;
  if (kind >= 2) {
    NSArray<NSString *> *args = @[
      gDevScriptPath,
      @"--internal-build-host",
      gTargetName,
      [NSString stringWithFormat:@"%u", gen],
      dylibOut,
    ];
    if (!RunDevBuildCommand(args, &output)) {
      LogStderr([NSString
          stringWithFormat:@"\n[sapling-hot] native build failed (keeping current UI alive):\n%@\n",
                           output]);
      return;
    }
    NSString *stateOut = [hotDir
        stringByAppendingPathComponent:[NSString stringWithFormat:@"state-%@-%d.json", gTargetName,
                                                                  (int)getpid()]];
    SPLHotScheduleHostRestart(stateOut.UTF8String, dylibOut.UTF8String);
    return;
  }

  NSArray<NSString *> *args = @[
    gDevScriptPath,
    @"--internal-build-guest",
    gPkgDir,
    dylibOut,
  ];
  if (!RunDevBuildCommand(args, &output)) {
    LogStderr([NSString
        stringWithFormat:@"\n[sapling-hot] build failed (keeping current UI alive):\n%@\n",
                         output]);
    return;
  }
  SPLHotScheduleDylib(dylibOut.UTF8String);
}

static void DrainBuildQueue(void) {
  while (1) {
    pthread_mutex_lock(&gHostLock);
    int32_t kind = gPendingBuildKind;
    gPendingBuildKind = 0;
    if (kind == 0) {
      gBuildRunning = NO;
      pthread_mutex_unlock(&gHostLock);
      return;
    }
    pthread_mutex_unlock(&gHostLock);
    @autoreleasepool {
      ExecuteBuild(kind);
    }
  }
}

static void EnqueueBuild(int32_t kind) {
  if (kind <= 0) {
    return;
  }
  BOOL shouldSchedule = NO;
  pthread_mutex_lock(&gHostLock);
  if (kind > gPendingBuildKind) {
    gPendingBuildKind = kind;
  }
  if (!gBuildRunning) {
    gBuildRunning = YES;
    shouldSchedule = YES;
  }
  pthread_mutex_unlock(&gHostLock);
  if (shouldSchedule) {
    dispatch_async(gBuildQueue, ^{
      DrainBuildQueue();
    });
  }
}

static void OnFsEvents(ConstFSEventStreamRef streamRef, void *clientCallBackInfo, size_t numEvents,
                       void *eventPaths, const FSEventStreamEventFlags eventFlags[],
                       const FSEventStreamEventId eventIds[]) {
  (void)streamRef;
  (void)clientCallBackInfo;
  (void)numEvents;
  (void)eventFlags;
  (void)eventIds;
  NSArray<NSString *> *paths = (__bridge NSArray<NSString *> *)eventPaths;
  int32_t maxKind = 0;
  for (NSString *path in paths) {
    int32_t kind = ClassifyChangedPath(path);
    if (kind > maxKind) {
      maxKind = kind;
    }
  }
  if (maxKind > 0) {
    EnqueueBuild(maxKind);
  }
}

static void StartWatchers(void) {
  gFsQueue = dispatch_queue_create("dev.sapling.hot.fs", DISPATCH_QUEUE_SERIAL);
  gBuildQueue = dispatch_queue_create("dev.sapling.hot.build", DISPATCH_QUEUE_SERIAL);

  NSString *saplingRoot = [gRootDir stringByAppendingPathComponent:@"sapling"];
  NSMutableArray<NSString *> *watchRoots = [[NSMutableArray alloc] init];
  [watchRoots addObject:saplingRoot];
  if (![gPkgDir isEqualToString:saplingRoot] && ![gPkgDir hasPrefix:gSaplingPrefix]) {
    [watchRoots addObject:gPkgDir];
  }

  FSEventStreamCreateFlags flags = kFSEventStreamCreateFlagUseCFTypes |
                                   kFSEventStreamCreateFlagFileEvents |
                                   kFSEventStreamCreateFlagNoDefer;
  gFsStream =
      FSEventStreamCreate(kCFAllocatorDefault, OnFsEvents, NULL, (__bridge CFArrayRef)watchRoots,
                          kFSEventStreamEventIdSinceNow, 0.08, flags);
  if (gFsStream != NULL) {
    FSEventStreamSetDispatchQueue(gFsStream, gFsQueue);
    FSEventStreamStart(gFsStream);
  }

  signal(SIGUSR1, SIG_IGN);
  signal(SIGUSR2, SIG_IGN);
  gSigUsr1 = dispatch_source_create(DISPATCH_SOURCE_TYPE_SIGNAL, SIGUSR1, 0, gFsQueue);
  dispatch_source_set_event_handler(gSigUsr1, ^{
    EnqueueBuild(1);
  });
  dispatch_resume(gSigUsr1);

  gSigUsr2 = dispatch_source_create(DISPATCH_SOURCE_TYPE_SIGNAL, SIGUSR2, 0, gFsQueue);
  dispatch_source_set_event_handler(gSigUsr2, ^{
    SPLHotClearSlots();
    EnqueueBuild(1);
  });
  dispatch_resume(gSigUsr2);
}

static void StopWatchers(void) {
  if (gFsStream != NULL) {
    FSEventStreamStop(gFsStream);
    FSEventStreamInvalidate(gFsStream);
    FSEventStreamRelease(gFsStream);
    gFsStream = NULL;
  }
  if (gSigUsr1 != NULL) {
    dispatch_source_cancel(gSigUsr1);
    gSigUsr1 = NULL;
  }
  if (gSigUsr2 != NULL) {
    dispatch_source_cancel(gSigUsr2);
    gSigUsr2 = NULL;
  }
}

static double ElapsedSinceBuildStartMs(void) {
  pthread_mutex_lock(&gHostLock);
  double startedAt = gPendingBuildStartedAt;
  pthread_mutex_unlock(&gHostLock);
  if (startedAt <= 0.0) {
    return 0.0;
  }
  return (CACurrentMediaTime() - startedAt) * 1000.0;
}

static uint32_t NextGenForExec(void) {
  pthread_mutex_lock(&gHostLock);
  uint32_t nextGen = gNextBuildGen;
  pthread_mutex_unlock(&gHostLock);
  return nextGen;
}

int main(int argc, char **argv) {
  NSString *dylibPath = nil;
  NSString *restoreStatePath = nil;

  for (int i = 1; i + 1 < argc; i += 2) {
    NSString *flag = SPLStringFromUTF8(argv[i]);
    NSString *val = SPLStringFromUTF8(argv[i + 1]);
    if ([flag isEqualToString:@"--root"]) {
      gRootDir = [val stringByStandardizingPath];
    } else if ([flag isEqualToString:@"--pkg"]) {
      gPkgDir = [val stringByStandardizingPath];
    } else if ([flag isEqualToString:@"--name"]) {
      gTargetName = val;
    } else if ([flag isEqualToString:@"--dylib"]) {
      dylibPath = val;
    } else if ([flag isEqualToString:@"--host-bin"]) {
      gHostBinPath = val;
    } else if ([flag isEqualToString:@"--restore-state"]) {
      restoreStatePath = val;
    } else if ([flag isEqualToString:@"--gen"]) {
      NSInteger parsed = val.integerValue;
      if (parsed > 1) {
        gNextBuildGen = (uint32_t)parsed;
      }
    }
  }

  if (gRootDir.length == 0 || gPkgDir.length == 0 || gTargetName.length == 0 ||
      dylibPath.length == 0 || gHostBinPath.length == 0) {
    LogStderr(@"[sapling-hot] missing required host arguments\n");
    return 2;
  }

  gDevScriptPath = [gRootDir stringByAppendingPathComponent:@"scripts/dev.sh"];
  gSaplingPrefix =
      [[gRootDir stringByAppendingPathComponent:@"sapling"] stringByAppendingString:@"/"];
  gPkgPrefix = [gPkgDir stringByAppendingString:@"/"];

  int32_t nextReloadKind = 0;
  if (restoreStatePath.length > 0 && SPLHotReadStateFile(restoreStatePath.UTF8String)) {
    nextReloadKind = 2;
  }

  StartWatchers();
  LogStderr([NSString stringWithFormat:@"[sapling-hot] watching %@ and sapling/ (target=%@)\n",
                                       gPkgDir, gTargetName]);

  int exitCode = 0;
  BOOL keepRunning = YES;
  while (keepRunning) {
    @autoreleasepool {
      keepRunning = NO;
      void *handle = dlopen(dylibPath.UTF8String, RTLD_NOW | RTLD_LOCAL);
      if (handle == NULL) {
        const char *dlErr = dlerror();
        LogStderr([NSString stringWithFormat:@"[sapling-hot] dlopen failed for %@: %s\n", dylibPath,
                                             dlErr != NULL ? dlErr : "unknown"]);
        exitCode = 1;
        continue;
      }
      union {
        void *raw;
        SPLGuestMainFn fn;
      } entry;
      entry.raw = dlsym(handle, "SPLHotGuestMain");
      if (entry.fn == NULL) {
        LogStderr([NSString
            stringWithFormat:@"[sapling-hot] missing SPLHotGuestMain in %@\n", dylibPath]);
        dlclose(handle);
        exitCode = 1;
        continue;
      }

      SPLHotEnterGeneration(nextReloadKind);
      if (nextReloadKind == 2) {
        LogStderr([NSString stringWithFormat:@"[sapling-hot] restarted host (gen #%u)\n",
                                             (unsigned int)SPLCurrentHandlerGeneration()]);
      } else if (nextReloadKind == 1) {
        LogStderr([NSString stringWithFormat:@"[sapling-hot] reloaded gen #%u in %.0fms\n",
                                             (unsigned int)SPLCurrentHandlerGeneration(),
                                             ElapsedSinceBuildStartMs()]);
      }

      char *guestArg0 = strdup(gHostBinPath.UTF8String);
      char *guestArgv[] = {guestArg0, NULL};
      exitCode = entry.fn(1, guestArgv);
      free(guestArg0);

      dlclose(handle);

      if (SPLShouldQuit()) {
        continue;
      }

      char *nextDylibCstr = NULL;
      if (SPLHotConsumePendingDylib(&nextDylibCstr)) {
        unlink(dylibPath.UTF8String);
        dylibPath = SPLStringFromUTF8(nextDylibCstr);
        free(nextDylibCstr);
        nextReloadKind = 1;
        keepRunning = YES;
        continue;
      }

      char *stateFileCstr = NULL;
      char *restartDylibCstr = NULL;
      if (SPLHotConsumeHostRestart(&stateFileCstr, &restartDylibCstr)) {
        SPLHotWriteStateFile(stateFileCstr);
        unlink(dylibPath.UTF8String);
        StopWatchers();

        NSString *genStr = [NSString stringWithFormat:@"%u", NextGenForExec()];
        char *restartArgv[] = {
            strdup(gHostBinPath.UTF8String),
            strdup("--root"),
            strdup(gRootDir.UTF8String),
            strdup("--pkg"),
            strdup(gPkgDir.UTF8String),
            strdup("--name"),
            strdup(gTargetName.UTF8String),
            strdup("--dylib"),
            restartDylibCstr,
            strdup("--host-bin"),
            strdup(gHostBinPath.UTF8String),
            strdup("--restore-state"),
            stateFileCstr,
            strdup("--gen"),
            strdup(genStr.UTF8String),
            NULL,
        };
        execv(gHostBinPath.UTF8String, restartArgv);
        LogStderr([NSString stringWithFormat:@"[sapling-hot] execv failed: %s\n", strerror(errno)]);
        size_t argvCount = sizeof(restartArgv) / sizeof(restartArgv[0]);
        for (size_t idx = 0; idx < argvCount; idx++) {
          free(restartArgv[idx]);
        }
        exitCode = 1;
      }
    }
  }

  StopWatchers();
  return exitCode;
}
