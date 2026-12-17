#import "sapling_internal.h"

#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

@interface SaplingEvent : NSObject
@property(nonatomic, assign) uint64_t handler;
@property(nonatomic, assign) char *payload;
@end

@implementation SaplingEvent
- (void)dealloc {
  if (_payload != NULL) {
    free(_payload);
    _payload = NULL;
  }
}
@end

@implementation SaplingTarget
- (instancetype)initWithHandler:(uint64_t)handler {
  self = [super init];
  if (self != nil) {
    _handler = handler;
  }
  return self;
}

- (void)fire:(id)sender {
  (void)sender;
  const char *utf8 = self.payload != nil ? self.payload.UTF8String : NULL;
  SPLPostEvent(self.handler, utf8 != NULL ? utf8 : "");
}

- (void)fireSwitch:(NSSwitch *)sender {
  SPLPostEvent(self.handler, sender.state == NSControlStateValueOn ? "1" : "0");
}

- (void)firePopup:(NSPopUpButton *)sender {
  char buf[32];
  snprintf(buf, sizeof(buf), "%ld", (long)sender.indexOfSelectedItem);
  SPLPostEvent(self.handler, buf);
}

- (void)fireSegmented:(NSSegmentedControl *)sender {
  char buf[32];
  snprintf(buf, sizeof(buf), "%ld", (long)sender.selectedSegment);
  SPLPostEvent(self.handler, buf);
}

- (void)fireTimer:(NSTimer *)timer {
  (void)timer;
  SPLPostEvent(self.handler, "");
}
@end

static pthread_mutex_t gLock = PTHREAD_MUTEX_INITIALIZER;
static NSMutableDictionary<NSNumber *, id> *gHandles = nil;
static int64_t gNextHandle = 1;
static NSMutableArray<SaplingEvent *> *gEvents = nil;
static char *gCurrentPayload = NULL;
static BOOL gShouldQuit = NO;

static void EnsureInitTablesLocked(void) {
  if (gHandles == nil) {
    gHandles = [[NSMutableDictionary alloc] init];
  }
  if (gEvents == nil) {
    gEvents = [[NSMutableArray alloc] init];
  }
}

NSString *SPLStringFromUTF8(const char *cstr) {
  if (cstr == NULL) {
    return @"";
  }
  NSString *decoded = [NSString stringWithUTF8String:cstr];
  return decoded != nil ? decoded : @"";
}

double SPLClamp(double value, double minValue, double maxValue) {
  if (value < minValue) {
    return minValue;
  }
  if (value > maxValue) {
    return maxValue;
  }
  return value;
}

int64_t SPLPutHandle(id obj) {
  if (obj == nil) {
    return 0;
  }
  pthread_mutex_lock(&gLock);
  EnsureInitTablesLocked();
  int64_t handle = gNextHandle++;
  gHandles[@(handle)] = obj;
  pthread_mutex_unlock(&gLock);
  return handle;
}

id SPLGetHandle(int64_t handle) {
  if (handle <= 0) {
    return nil;
  }
  pthread_mutex_lock(&gLock);
  id obj = gHandles[@(handle)];
  pthread_mutex_unlock(&gLock);
  return obj;
}

void SPLDropHandle(int64_t handle) {
  if (handle <= 0) {
    return;
  }
  pthread_mutex_lock(&gLock);
  [gHandles removeObjectForKey:@(handle)];
  pthread_mutex_unlock(&gLock);
}

int64_t SPLRegisterView(NSView *view) {
  if (![view isKindOfClass:[NSView class]]) {
    return 0;
  }
  return SPLPutHandle(view);
}

NSView *SPLResolveView(int64_t handle) {
  id obj = SPLGetHandle(handle);
  return [obj isKindOfClass:[NSView class]] ? (NSView *)obj : nil;
}

void SPLWakeEventLoop(void) {
  if (NSApp == nil) {
    return;
  }
  NSEvent *wake = [NSEvent otherEventWithType:NSEventTypeApplicationDefined
                                     location:NSZeroPoint
                                modifierFlags:0
                                    timestamp:0
                                 windowNumber:0
                                      context:nil
                                      subtype:0
                                        data1:0
                                        data2:0];
  if (wake != nil) {
    [NSApp postEvent:wake atStart:NO];
  }
}

void SPLPostEvent(uint64_t handler, const char *payload) {
  if (handler == 0) {
    return;
  }
  uint32_t curGen = SPLCurrentHandlerGeneration();
  if (curGen > 0 && (uint32_t)(handler >> 32) != curGen) {
    return;
  }
  SaplingEvent *ev = [[SaplingEvent alloc] init];
  ev.handler = handler;
  ev.payload = strdup(payload != NULL ? payload : "");
  pthread_mutex_lock(&gLock);
  EnsureInitTablesLocked();
  [gEvents addObject:ev];
  pthread_mutex_unlock(&gLock);
  SPLWakeEventLoop();
}

void *SPLPostEventPtr(void) { return (void *)SPLPostEvent; }

void SPLQuit(void) {
  pthread_mutex_lock(&gLock);
  gShouldQuit = YES;
  pthread_mutex_unlock(&gLock);
  SPLWakeEventLoop();
}

bool SPLShouldQuit(void) {
  pthread_mutex_lock(&gLock);
  BOOL quit = gShouldQuit;
  pthread_mutex_unlock(&gLock);
  return quit ? true : false;
}

void SPLClearStaleEvents(uint32_t activeGeneration) {
  pthread_mutex_lock(&gLock);
  EnsureInitTablesLocked();
  if (activeGeneration == 0) {
    [gEvents removeAllObjects];
  } else {
    NSMutableIndexSet *drop = [[NSMutableIndexSet alloc] init];
    for (NSUInteger i = 0; i < gEvents.count; i++) {
      if ((uint32_t)(gEvents[i].handler >> 32) != activeGeneration) {
        [drop addIndex:i];
      }
    }
    if (drop.count > 0) {
      [gEvents removeObjectsAtIndexes:drop];
    }
  }
  pthread_mutex_unlock(&gLock);
}

uint64_t SPLNextEvent(void) {
  SPLHotFinishRestore();
  while (1) {
    if (SPLHotHasPendingTransition()) {
      return 0;
    }
    pthread_mutex_lock(&gLock);
    EnsureInitTablesLocked();
    if (gEvents.count > 0) {
      SaplingEvent *ev = gEvents.firstObject;
      [gEvents removeObjectAtIndex:0];
      uint32_t curGen = SPLCurrentHandlerGeneration();
      if (curGen > 0 && (uint32_t)(ev.handler >> 32) != curGen) {
        pthread_mutex_unlock(&gLock);
        continue;
      }
      if (gCurrentPayload != NULL) {
        free(gCurrentPayload);
        gCurrentPayload = NULL;
      }
      gCurrentPayload = ev.payload;
      ev.payload = NULL;
      uint64_t handler = ev.handler;
      pthread_mutex_unlock(&gLock);
      return handler;
    }
    BOOL quit = gShouldQuit;
    pthread_mutex_unlock(&gLock);

    if (quit) {
      return 0;
    }

    @autoreleasepool {
      // Flush AppKit layout/display here because queued input events bypass kCFRunLoopBeforeWaiting
      for (NSWindow *win in NSApp.windows) {
        if (win.isVisible) {
          [win layoutIfNeeded];
          [win displayIfNeeded];
        }
      }
      NSEvent *nsevent = [NSApp nextEventMatchingMask:NSEventMaskAny
                                            untilDate:[NSDate distantFuture]
                                               inMode:NSDefaultRunLoopMode
                                              dequeue:YES];
      if (nsevent != nil) {
        if (nsevent.type != NSEventTypeApplicationDefined) {
          [NSApp sendEvent:nsevent];
        }
        [NSApp updateWindows];
      }
    }
  }
}

const char *SPLEventPayload(void) { return gCurrentPayload != NULL ? gCurrentPayload : ""; }
