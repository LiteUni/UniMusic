#import "unimusic_app.h"

#import <Foundation/Foundation.h>
#import <ServiceManagement/ServiceManagement.h>
#import <os/lock.h>
#include <stdlib.h>
#include <string.h>

static os_unfair_lock gTempStringLock = OS_UNFAIR_LOCK_INIT;
static char *gTempStrings[3] = {NULL, NULL, NULL};

static const char *ReturnTempCString(NSString *str, size_t slot) {
  const char *utf8 = str != nil ? str.UTF8String : "";
  const char *safe = utf8 != NULL ? utf8 : "";
  os_unfair_lock_lock(&gTempStringLock);
  free(gTempStrings[slot]);
  gTempStrings[slot] = strdup(safe);
  const char *out = gTempStrings[slot] != NULL ? gTempStrings[slot] : "";
  os_unfair_lock_unlock(&gTempStringLock);
  return out;
}

const char *UNIDataDir(void) {
  NSString *base =
      NSSearchPathForDirectoriesInDomains(NSApplicationSupportDirectory, NSUserDomainMask, YES)
          .firstObject;
  if (base == nil) {
    base = NSTemporaryDirectory();
  }
  NSString *dir = [base stringByAppendingPathComponent:@"UniMusic"];
  [[NSFileManager defaultManager] createDirectoryAtPath:dir
                            withIntermediateDirectories:YES
                                             attributes:nil
                                                  error:nil];
  return ReturnTempCString(dir, 0);
}

const char *UNIDefaultMusicDir(void) {
  NSString *base =
      NSSearchPathForDirectoriesInDomains(NSMusicDirectory, NSUserDomainMask, YES).firstObject;
  if (base == nil) {
    base = NSHomeDirectory();
  }
  NSString *dir = [base stringByAppendingPathComponent:@"UniMusic"];
  return ReturnTempCString(dir, 1);
}

const char *UNISystemLocale(void) {
  NSString *lang = [NSLocale preferredLanguages].firstObject;
  if (lang.length == 0) {
    lang = [NSLocale currentLocale].localeIdentifier;
  }
  if (lang.length == 0) {
    lang = @"en";
  }
  return ReturnTempCString(lang, 2);
}

bool UNILaunchAtLoginGet(void) {
  return [SMAppService mainAppService].status == SMAppServiceStatusEnabled;
}

bool UNILaunchAtLoginSet(bool enabled) {
  SMAppService *svc = [SMAppService mainAppService];
  NSError *err = nil;
  (void)(enabled ? [svc registerAndReturnError:&err] : [svc unregisterAndReturnError:&err]);
  return UNILaunchAtLoginGet();
}
