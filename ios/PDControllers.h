#import <UIKit/UIKit.h>
#import "StreamFrameViewController.h"

// Requests are serialized off the UI thread. Callbacks run on the main thread.
void PDNetwork(NSString *operation, NSString *argument, void (^completion)(NSDictionary *));

@interface PDHome : UITableViewController
+ (UINavigationController *)navigationRoot;
@end

@interface PDStream : StreamFrameViewController
@property(nonatomic, copy) NSString *tailAddress;
@end
