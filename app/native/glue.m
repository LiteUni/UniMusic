#import "unimusic_app.h"

#import "sapling_bridge.h"

void *UNIPostEventFn(void) { return (void *)SPLPostEvent; }
